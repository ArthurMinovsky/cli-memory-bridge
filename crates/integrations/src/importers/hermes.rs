use std::{fs, path::Path};

use anyhow::{Context, Result};
use cli_memory_core::{
    ProviderKind,
    models::{MessageRole, TranscriptMessage},
};
use serde_json::Value;

use super::{ImportedTranscript, path_stem};

pub fn import_hermes(path: impl AsRef<Path>) -> Result<ImportedTranscript> {
    let path = path.as_ref();
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read Hermes transcript at {}", path.display()))?;

    let mut conversation_id = None;
    let mut messages = Vec::new();

    for raw_line in content.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        let line: Value = serde_json::from_str(raw_line)
            .with_context(|| format!("failed to parse Hermes JSONL line in {}", path.display()))?;
        conversation_id = line
            .get("session_id")
            .or_else(|| line.get("sessionId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(conversation_id);

        let Some(role) = line.get("role").and_then(Value::as_str) else {
            // Check for tool_call events without a role
            if let Some(tool_name) = line.get("tool_name").and_then(Value::as_str) {
                let summary = summarize_hermes_tool(tool_name, &line);
                let content = if summary.is_empty() {
                    tool_name.to_owned()
                } else {
                    format!("{tool_name}: {summary}")
                };
                messages.push(TranscriptMessage {
                    message_id: format!("msg-{}", messages.len() + 1),
                    role: MessageRole::Tool,
                    content,
                });
            }
            continue;
        };
        let role = match role {
            "user" => MessageRole::User,
            "assistant" => MessageRole::Assistant,
            "system" => continue, // Skip system prompts
            "tool" => {
                // Tool result lines — skip the raw output
                continue;
            }
            _ => continue,
        };

        // Extract text content
        let text = line
            .get("content")
            .or_else(|| line.get("text"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or_default();
        if !text.is_empty() {
            messages.push(TranscriptMessage {
                message_id: format!("msg-{}", messages.len() + 1),
                role,
                content: text.to_owned(),
            });
        }

        // Extract tool_calls from assistant messages
        if role == MessageRole::Assistant {
            if let Some(tool_calls) = line.get("tool_calls").and_then(Value::as_array) {
                for call in tool_calls {
                    let name = call
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| call.get("name").and_then(Value::as_str))
                        .unwrap_or_default();
                    if name.is_empty() {
                        continue;
                    }
                    let summary = summarize_hermes_tool_call(name, call);
                    let content = if summary.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{name}: {summary}")
                    };
                    messages.push(TranscriptMessage {
                        message_id: format!("msg-{}", messages.len() + 1),
                        role: MessageRole::Tool,
                        content,
                    });
                }
            }
        }
    }

    Ok(ImportedTranscript {
        provider: ProviderKind::Hermes,
        conversation_id: conversation_id.unwrap_or_else(|| path_stem(path)),
        messages,
    })
}

fn summarize_hermes_tool(name: &str, line: &Value) -> String {
    let args = line.get("tool_args").or_else(|| line.get("arguments"));
    extract_tool_key_arg(name, args)
}

fn summarize_hermes_tool_call(name: &str, call: &Value) -> String {
    // Hermes tool_calls follow OpenAI format: function.arguments is a JSON string
    let args_raw = call
        .get("function")
        .and_then(|f| f.get("arguments"))
        .or_else(|| call.get("arguments"));

    let parsed: Option<Value> = args_raw.and_then(|a| {
        if let Some(s) = a.as_str() {
            serde_json::from_str(s).ok()
        } else {
            Some(a.clone())
        }
    });

    extract_tool_key_arg(name, parsed.as_ref())
}

fn extract_tool_key_arg(name: &str, args: Option<&Value>) -> String {
    let Some(args) = args else {
        return String::new();
    };

    match name {
        "bash" | "shell" | "execute" | "run_command" => args
            .get("command")
            .or_else(|| args.get("cmd"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "read" | "read_file" | "view" | "cat" => args
            .get("path")
            .or_else(|| args.get("file_path"))
            .or_else(|| args.get("file"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "write" | "write_file" | "edit" | "patch" => args
            .get("path")
            .or_else(|| args.get("file_path"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "search" | "grep" | "rg" => args
            .get("query")
            .or_else(|| args.get("pattern"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "glob" | "list" | "ls" => args
            .get("pattern")
            .or_else(|| args.get("path"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => args
            .get("command")
            .or_else(|| args.get("path"))
            .or_else(|| args.get("query"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}
