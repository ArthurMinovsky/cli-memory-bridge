use std::{fs, path::Path};

use anyhow::{Context, Result};
use cli_memory_core::{
    ProviderKind,
    models::{MessageRole, TranscriptMessage},
};
use serde_json::Value;

use super::{ImportedTranscript, path_stem};

pub fn import_zed(path: impl AsRef<Path>) -> Result<ImportedTranscript> {
    let path = path.as_ref();
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read Zed conversation at {}", path.display()))?;
    let root: Value = serde_json::from_str(&content).with_context(|| {
        format!(
            "failed to parse Zed conversation JSON in {}",
            path.display()
        )
    })?;

    let conversation_id = root
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| path_stem(path));

    let summary = root
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or_default();

    let mut messages = Vec::new();
    if let Some(entries) = root.get("messages").and_then(Value::as_array) {
        for entry in entries {
            let metadata = entry.get("metadata");
            let Some(role) = metadata
                .and_then(|value| value.get("role"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let role = match role {
                "user" => MessageRole::User,
                "assistant" => MessageRole::Assistant,
                "system" => continue, // Skip system messages
                _ => continue,
            };

            let text = entry
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or_default();

            if text.is_empty() {
                continue;
            }

            messages.push(TranscriptMessage {
                message_id: format!("msg-{}", messages.len() + 1),
                role,
                content: text.to_owned(),
            });

            // Extract tool use from assistant messages
            if role == MessageRole::Assistant {
                if let Some(tool_calls) = metadata
                    .and_then(|m| m.get("tool_calls"))
                    .and_then(Value::as_array)
                {
                    for call in tool_calls {
                        let name = call
                            .get("name")
                            .or_else(|| call.get("function").and_then(|f| f.get("name")))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if name.is_empty() {
                            continue;
                        }
                        let summary = summarize_zed_tool(name, call);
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
    }

    let has_substantive_text = messages
        .iter()
        .any(|message| matches!(message.role, MessageRole::User | MessageRole::Assistant));

    if has_substantive_text && !summary.is_empty() {
        messages.insert(
            0,
            TranscriptMessage {
                message_id: "msg-1".to_owned(),
                role: MessageRole::System,
                content: format!("Summary: {summary}"),
            },
        );
        for (index, message) in messages.iter_mut().enumerate().skip(1) {
            message.message_id = format!("msg-{}", index + 1);
        }
    }

    Ok(ImportedTranscript {
        provider: ProviderKind::Zed,
        conversation_id,
        messages,
    })
}

fn summarize_zed_tool(name: &str, call: &Value) -> String {
    let args = call
        .get("arguments")
        .or_else(|| call.get("function").and_then(|f| f.get("arguments")));

    // Arguments may be a JSON string that needs parsing
    let parsed: Option<Value> = args.and_then(|a| {
        if let Some(s) = a.as_str() {
            serde_json::from_str(s).ok()
        } else {
            Some(a.clone())
        }
    });

    let Some(args) = parsed.as_ref() else {
        return String::new();
    };

    match name {
        "terminal" | "bash" | "shell" => args
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "read_file" | "view" => args
            .get("path")
            .or_else(|| args.get("file_path"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "edit_file" | "write_file" | "create_file" => args
            .get("path")
            .or_else(|| args.get("file_path"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "search" | "grep" => args
            .get("query")
            .or_else(|| args.get("pattern"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "list_directory" | "ls" => args
            .get("path")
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
