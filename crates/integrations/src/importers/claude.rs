use std::{fs, path::Path};

use anyhow::{Context, Result};
use cli_memory_core::{
    models::{MessageRole, TranscriptMessage},
    ProviderKind,
};
use serde_json::Value;

use super::{message_role, ImportedTranscript};

pub fn import_claude(path: impl AsRef<Path>) -> Result<ImportedTranscript> {
    let path = path.as_ref();
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read Claude transcript at {}", path.display()))?;

    let mut conversation_id = None;
    let mut messages = Vec::new();

    for raw_line in content.lines() {
        if raw_line.trim().is_empty() {
            continue;
        }

        let line: Value = serde_json::from_str(raw_line)
            .with_context(|| format!("failed to parse Claude JSONL line in {}", path.display()))?;

        conversation_id = line
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(conversation_id);

        // Skip noise event types
        match line.get("type").and_then(Value::as_str) {
            Some(
                "progress" | "file-history-snapshot" | "system" | "queue-operation" | "last-prompt",
            ) => continue,
            _ => {}
        }

        let Some(message) = line.get("message") else {
            continue;
        };
        let default_role = message
            .get("role")
            .and_then(Value::as_str)
            .context("Claude transcript message missing role")?;
        let content = message
            .get("content")
            .context("Claude transcript message missing content")?;

        if let Some(content_blocks) = content.as_array() {
            for (role, text) in extract_claude_messages(content_blocks, default_role)? {
                if text.is_empty() {
                    continue;
                }

                messages.push(TranscriptMessage {
                    message_id: format!("msg-{}", messages.len() + 1),
                    role,
                    content: text,
                });
            }
        } else if let Some(text) = content.as_str().map(str::trim) {
            if let Some(role) = message_role(default_role) {
                if !text.is_empty() {
                    messages.push(TranscriptMessage {
                        message_id: format!("msg-{}", messages.len() + 1),
                        role,
                        content: text.to_owned(),
                    });
                }
            }
        }
    }

    Ok(ImportedTranscript {
        provider: ProviderKind::Claude,
        conversation_id: conversation_id.unwrap_or_else(|| path_stem(path)),
        messages,
    })
}

fn extract_claude_messages(
    content: &[Value],
    default_role: &str,
) -> Result<Vec<(MessageRole, String)>> {
    let mut messages = Vec::new();

    for block in content {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                let Some(role) = message_role(default_role) else {
                    continue;
                };
                let text = block
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if !text.is_empty() {
                    messages.push((role, text.to_owned()));
                }
            }
            Some("tool_use") => {
                let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                let summary = summarize_tool_input(name, block.get("input"));
                messages.push((MessageRole::Tool, format!("{name}: {summary}")));
            }
            Some("tool_result") => {
                // Tool results often contain raw file contents, command output, or hook text.
                // Keep the tool call summary instead.
            }
            _ => {}
        }
    }

    Ok(messages)
}

fn summarize_tool_input(name: &str, input: Option<&Value>) -> String {
    let Some(input) = input else {
        return String::new();
    };
    match name {
        "Bash" | "bash" => input
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "Read" | "read" | "View" | "view" => input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "Edit" | "edit" | "Write" | "write" => input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "Grep" | "grep" | "rg" => input
            .get("pattern")
            .or_else(|| input.get("query"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "Glob" | "glob" => input
            .get("pattern")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "Agent" | "agent" => input
            .get("task")
            .or_else(|| input.get("prompt"))
            .and_then(Value::as_str)
            .map(|text| truncate_str(text, 200))
            .unwrap_or_default(),
        _ => {
            // For MCP tools and others, try common keys
            input
                .get("query")
                .or_else(|| input.get("command"))
                .or_else(|| input.get("path"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        }
    }
}

fn truncate_str(s: &str, max_len: usize) -> String {
    if s.len() <= max_len {
        s.to_owned()
    } else {
        let end = s
            .char_indices()
            .map(|(index, _)| index)
            .take_while(|index| *index <= max_len)
            .last()
            .unwrap_or(0);
        format!("{}...", &s[..end])
    }
}

fn path_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_owned()
}
