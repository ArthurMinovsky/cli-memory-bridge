use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::Utc;
use cli_memory_core::{ProviderKind, models::MessageRole};
use cli_memory_engine::{Embedder, MessageRow, ResumeSections, RetrievalService, Storage};
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    bootstrap::{configured_db_path, configured_home, run_refresh},
    doctor,
};

const RESUME_MIDDLE_CONTEXT_BUDGET: usize = 1200;

pub fn health_check(status: &crate::doctor::DoctorStatus) -> Value {
    json!({
        "status": "ok",
        "db_ready": status.db_ready,
        "embedder_ready": status.embedder_ready,
        "vector_ready": status.vector_ready,
        "detected_providers": status.detected_providers,
    })
}

pub fn get_context_bundle(
    db_path: impl AsRef<Path>,
    query: &str,
    char_budget: usize,
) -> Result<Value> {
    context_bundle_from_storage_search(db_path, query, char_budget)
}

pub fn context_bundle_with_service(
    service: &RetrievalService,
    query: &str,
    char_budget: usize,
) -> Result<Value> {
    let bundle = service.context_bundle(query, char_budget)?;
    Ok(json!({
        "status": "ok",
        "query": query,
        "char_budget": char_budget,
        "bundle": bundle,
    }))
}

pub fn context_bundle_with_hashing_service(
    db_path: impl AsRef<Path>,
    query: &str,
    char_budget: usize,
) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let service = RetrievalService::from_storage_with_embedder(&storage, Embedder::hashing(128))?;
    let bundle = service.context_bundle(query, char_budget)?;
    Ok(json!({
        "status": "ok",
        "query": query,
        "char_budget": char_budget,
        "bundle": bundle,
    }))
}

fn context_bundle_from_storage_search(
    db_path: impl AsRef<Path>,
    query: &str,
    char_budget: usize,
) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    if let Some(bundle) = storage.resume_bundle(query)? {
        return Ok(json!({
            "status": "ok",
            "query": query,
            "char_budget": char_budget,
            "bundle": truncate_bundle_hits_to_budget(vec![bundle], char_budget),
        }));
    }

    let bundles = storage.search_conversation_bundles(
        query,
        context_bundle_storage_search_limit(char_budget),
    )?;
    let bundle = truncate_bundle_hits_to_budget(bundles, char_budget);
    Ok(json!({
        "status": "ok",
        "query": query,
        "char_budget": char_budget,
        "bundle": bundle,
    }))
}

fn context_bundle_storage_search_limit(char_budget: usize) -> usize {
    ((char_budget / 300).max(1) * 3).clamp(4, 12)
}

fn truncate_bundle_hits_to_budget(hits: Vec<String>, char_budget: usize) -> String {
    let mut out = String::new();
    for hit in hits {
        let separator = if out.is_empty() { "" } else { "\n\n" };
        if out.len() + separator.len() + hit.len() > char_budget {
            break;
        }

        out.push_str(separator);
        out.push_str(&hit);
    }
    out
}

pub fn discover_providers() -> Result<Value> {
    let home = configured_home()?;
    let detected = cli_memory_integrations::detect_providers(&home)?;
    Ok(json!({
        "status": "ok",
        "providers": detected.into_iter().map(|item| {
            json!({
                "provider": item.provider.as_slug(),
                "paths": item.paths.into_iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
            })
        }).collect::<Vec<_>>(),
    }))
}

pub fn refresh_imports() -> Result<Value> {
    let summary = run_refresh()?;
    Ok(json!({
        "status": "ok",
        "provider_count": summary.provider_count,
        "checkpoint_count": summary.checkpoint_count,
        "imported_conversations": summary.imported_conversations,
        "imported_messages": summary.imported_messages,
        "providers": summary.providers,
    }))
}

fn auto_refresh_on_startup() -> Result<()> {
    eprintln!("cmb: refreshing local conversation sources on MCP startup...");
    run_refresh()?;
    Ok(())
}

pub fn resume_conversation(db_path: impl AsRef<Path>, hash_id: &str) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let bundle = render_resume_bundle(&storage, hash_id)?;
    Ok(json!({
        "status": if bundle.is_some() { "ok" } else { "not_found" },
        "hash_id": hash_id,
        "bundle": bundle,
    }))
}

pub fn search_conversations(db_path: impl AsRef<Path>, query: &str, limit: usize) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let service = RetrievalService::from_storage(&storage)?;
    let results = service.search_lines(query, limit)?;
    Ok(json!({
        "status": "ok",
        "query": query,
        "results": results,
    }))
}

pub fn get_recent_history(db_path: impl AsRef<Path>, limit: usize) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let messages = storage.list_recent_messages(limit)?;
    Ok(json!({
        "status": "ok",
        "messages": messages.into_iter().map(|message| {
            json!({
                "provider": message.provider.as_slug(),
                "conversation_id": message.conversation_id,
                "message_id": message.message_id,
                "role": role_slug(message.role),
                "content": message.content,
            })
        }).collect::<Vec<_>>(),
    }))
}

pub fn render_resume_bundle(storage: &Storage, hash_id: &str) -> Result<Option<String>> {
    let Some(sections) = storage.resume_sections(hash_id)? else {
        return Ok(None);
    };

    let mut parts = Vec::new();
    let opening = render_resume_rows(&sections.opening);
    if !opening.is_empty() {
        parts.push(opening);
    }

    let signals = render_resume_rows(&sections.signals);
    if !signals.is_empty() {
        parts.push(signals);
    }

    if let Some(middle_context) = build_resume_middle_context(&sections)? {
        parts.push(format!("middle_context:\n{middle_context}"));
    }

    let latest = render_resume_rows(&sections.latest);
    if !latest.is_empty() {
        parts.push(latest);
    }

    if parts.is_empty() {
        Ok(None)
    } else {
        Ok(Some(parts.join("\n\n")))
    }
}

fn build_resume_middle_context(sections: &ResumeSections) -> Result<Option<String>> {
    if sections.middle.is_empty() {
        return Ok(None);
    }

    let query = build_resume_middle_context_query(sections);
    let mut service = RetrievalService::hashing(128)?;
    for row in &sections.middle {
        service.ingest_text(
            row.provider.as_slug(),
            &row.conversation_id,
            &format!("{}: {}", message_role_slug(row.role), row.content),
        )?;
    }

    let value = context_bundle_with_service(&service, &query, RESUME_MIDDLE_CONTEXT_BUDGET)?;
    let bundle = value["bundle"].as_str().unwrap_or_default().trim().to_owned();
    if bundle.is_empty() {
        Ok(None)
    } else {
        Ok(Some(bundle))
    }
}

fn build_resume_middle_context_query(sections: &ResumeSections) -> String {
    let mut parts = Vec::new();
    if let Some(first_user) = sections.opening.iter().find(|row| row.role == MessageRole::User) {
        parts.push(first_user.content.clone());
    }
    if let Some(last_user) = sections.latest.iter().rev().find(|row| row.role == MessageRole::User)
    {
        if parts.last() != Some(&last_user.content) {
            parts.push(last_user.content.clone());
        }
    }
    if parts.is_empty() {
        sections
            .middle
            .iter()
            .take(4)
            .map(|row| row.content.clone())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        parts.join("\n")
    }
}

fn render_resume_rows(rows: &[MessageRow]) -> String {
    rows.iter()
        .map(|row| format!("{}: {}", message_role_slug(row.role), row.content))
        .collect::<Vec<_>>()
        .join("\n")
}

fn message_role_slug(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

pub fn search_history(db_path: impl AsRef<Path>, query: &str, limit: usize) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let results = storage.search_conversations(query, limit)?;
    Ok(json!({
        "status": "ok",
        "query": query,
        "results": results,
    }))
}

pub fn save_message(
    db_path: impl AsRef<Path>,
    provider: ProviderKind,
    conversation_id: &str,
    message_id: &str,
    role: MessageRole,
    content: &str,
) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    storage.save_message(provider, conversation_id, message_id, role, content)?;
    let embedder = Embedder::global();
    let vector = embedder.embed_documents(&[content.to_owned()])?;
    storage.save_message_embedding(provider, conversation_id, message_id, &vector[0])?;
    Ok(json!({
        "status": "ok",
        "provider": provider.as_slug(),
        "conversation_id": conversation_id,
        "message_id": message_id,
    }))
}

pub fn save_conversation_turn(
    db_path: impl AsRef<Path>,
    provider: ProviderKind,
    conversation_id: &str,
    user_message: &str,
    assistant_message: &str,
) -> Result<Value> {
    let millis = Utc::now().timestamp_millis();
    let user_id = format!("user-{millis}");
    let assistant_id = format!("assistant-{millis}");
    save_message(
        &db_path,
        provider,
        conversation_id,
        &user_id,
        MessageRole::User,
        user_message,
    )?;
    save_message(
        &db_path,
        provider,
        conversation_id,
        &assistant_id,
        MessageRole::Assistant,
        assistant_message,
    )?;
    Ok(json!({
        "status": "ok",
        "provider": provider.as_slug(),
        "conversation_id": conversation_id,
        "message_ids": [user_id, assistant_id],
    }))
}

pub fn forget_conversation(
    db_path: impl AsRef<Path>,
    provider: ProviderKind,
    hash_id: &str,
) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let forgotten = storage.forget_conversation(provider, hash_id)?;
    Ok(json!({
        "status": if forgotten { "ok" } else { "not_found" },
        "provider": provider.as_slug(),
        "hash_id": hash_id,
        "forgotten": forgotten,
    }))
}

pub fn delete_history(
    db_path: impl AsRef<Path>,
    provider: ProviderKind,
    hash_id: &str,
) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let deleted = storage.delete_history(provider, hash_id)?;
    Ok(json!({
        "status": if deleted { "ok" } else { "not_found" },
        "provider": provider.as_slug(),
        "hash_id": hash_id,
        "deleted": deleted,
    }))
}

pub fn clear_session(
    db_path: impl AsRef<Path>,
    provider: ProviderKind,
    hash_id: &str,
) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    let cleared = storage.clear_session(provider, hash_id)?;
    Ok(json!({
        "status": if cleared { "ok" } else { "not_found" },
        "provider": provider.as_slug(),
        "hash_id": hash_id,
        "cleared": cleared,
    }))
}

pub fn memory_stats(db_path: impl AsRef<Path>) -> Result<Value> {
    let storage = Storage::open(db_path)?;
    Ok(json!({
        "status": "ok",
        "active_conversations": storage.count_active_conversations()?,
        "total_conversations": storage.count_conversations()?,
        "total_messages": storage.count_messages()?,
        "total_embeddings": storage.count_message_embeddings()?,
        "total_checkpoints": storage.list_checkpoints()?.len(),
    }))
}

#[derive(Clone)]
struct CliMemoryMcpServer {
    db_path: PathBuf,
    retrieval: std::sync::Arc<std::sync::RwLock<Option<cli_memory_engine::RetrievalService>>>,
}

impl CliMemoryMcpServer {
    fn new() -> Result<Self> {
        Ok(Self {
            db_path: configured_db_path()?,
            retrieval: std::sync::Arc::new(std::sync::RwLock::new(None)),
        })
    }

    fn invalidate_retrieval_cache(&self) {
        if let Ok(mut locked) = self.retrieval.write() {
            *locked = None;
        }
    }
}

#[tool_router]
impl CliMemoryMcpServer {
    #[tool(
        name = "doctor",
        description = "Return cli-memory server and storage health."
    )]
    fn health_check(&self) -> std::result::Result<String, ErrorData> {
        render_json(health_check(&doctor::inspect().map_err(internal_error)?))
    }

    #[tool(
        name = "discover-providers",
        description = "Detect supported local transcript providers on this machine."
    )]
    fn discover_providers(&self) -> std::result::Result<String, ErrorData> {
        render_json(discover_providers().map_err(internal_error)?)
    }

    #[tool(
        name = "refresh",
        description = "Incrementally import newly changed conversation sources."
    )]
    fn refresh_imports(&self) -> std::result::Result<String, ErrorData> {
        let value = refresh_imports().map_err(internal_error)?;
        self.invalidate_retrieval_cache();
        render_json(value)
    }

    #[tool(
        name = "resume",
        description = "Resume a stored conversation transcript by stable hash id."
    )]
    fn resume_conversation(
        &self,
        Parameters(ResumeConversationArgs { hash_id }): Parameters<ResumeConversationArgs>,
    ) -> std::result::Result<String, ErrorData> {
        render_json(resume_conversation(&self.db_path, &hash_id).map_err(internal_error)?)
    }

    #[tool(
        name = "conv-search",
        description = "Search imported conversation content."
    )]
    fn search_conversations(
        &self,
        Parameters(SearchConversationsArgs { query, limit }): Parameters<SearchConversationsArgs>,
    ) -> std::result::Result<String, ErrorData> {
        let target_limit = limit.unwrap_or(10);
        let fetch_limit = std::cmp::max(target_limit * 3, 12);

        let storage = Storage::open(&self.db_path).map_err(internal_error)?;
        let keyword_hits = storage
            .search_conversations(&query, fetch_limit)
            .unwrap_or_default();

        let mut semantic_hits = Vec::new();
        if let Ok(locked) = self.retrieval.read() {
            if let Some(service) = locked.as_ref() {
                semantic_hits = service
                    .search_lines(&query, fetch_limit)
                    .unwrap_or_default();
            }
        }

        let mut merged: std::collections::HashMap<String, (f32, f32)> =
            std::collections::HashMap::new();

        for (rank, hit) in keyword_hits.into_iter().enumerate() {
            let score = 1.0 / (rank as f32 + 1.0);
            merged.entry(hit).or_insert((0.0, 0.0)).0 = score;
        }

        for (rank, hit) in semantic_hits.into_iter().enumerate() {
            let score = 1.0 / (rank as f32 + 1.0);
            merged.entry(hit).or_insert((0.0, 0.0)).1 = score;
        }

        let mut ranked: Vec<(String, f32)> = merged
            .into_iter()
            .map(|(hit, (k_score, s_score))| (hit, k_score + s_score))
            .collect();

        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let results: Vec<String> = ranked
            .into_iter()
            .take(target_limit)
            .map(|(hit, _)| hit)
            .collect();

        render_json(json!({
            "status": "ok",
            "query": query,
            "results": results,
        }))
    }

    #[tool(
        name = "context-bundle",
        description = "Build a retrieval bundle for a query."
    )]
    fn get_context_bundle(
        &self,
        Parameters(GetContextBundleArgs { query, char_budget }): Parameters<GetContextBundleArgs>,
    ) -> std::result::Result<String, ErrorData> {
        render_json(
            context_bundle_from_storage_search(&self.db_path, &query, char_budget.unwrap_or(1200))
                .map_err(internal_error)?,
        )
    }

    #[tool(
        name = "recent-history",
        description = "Return recent stored messages."
    )]
    fn get_recent_history(
        &self,
        Parameters(GetRecentHistoryArgs { limit }): Parameters<GetRecentHistoryArgs>,
    ) -> std::result::Result<String, ErrorData> {
        render_json(get_recent_history(&self.db_path, limit.unwrap_or(20)).map_err(internal_error)?)
    }

    #[tool(
        name = "search-history",
        description = "Run storage-backed conversation search."
    )]
    fn search_history(
        &self,
        Parameters(SearchHistoryArgs { query, limit }): Parameters<SearchHistoryArgs>,
    ) -> std::result::Result<String, ErrorData> {
        render_json(search_history(&self.db_path, &query, limit.unwrap_or(10)).map_err(internal_error)?)
    }

    #[tool(
        name = "save-message",
        description = "Save a single provider-scoped message into memory."
    )]
    fn save_message(
        &self,
        Parameters(args): Parameters<SaveMessageArgs>,
    ) -> std::result::Result<String, ErrorData> {
        let value = save_message(
            &self.db_path,
            parse_provider(&args.provider).map_err(invalid_params)?,
            &args.conversation_id,
            &args.message_id,
            parse_role(&args.role).map_err(invalid_params)?,
            &args.content,
        )
        .map_err(internal_error)?;
        self.invalidate_retrieval_cache();
        render_json(value)
    }

    #[tool(
        name = "save-conversation-turn",
        description = "Save a user/assistant turn pair."
    )]
    fn save_conversation_turn(
        &self,
        Parameters(args): Parameters<SaveConversationTurnArgs>,
    ) -> std::result::Result<String, ErrorData> {
        let value = save_conversation_turn(
            &self.db_path,
            parse_provider(&args.provider).map_err(invalid_params)?,
            &args.conversation_id,
            &args.user_message,
            &args.assistant_message,
        )
        .map_err(internal_error)?;
        self.invalidate_retrieval_cache();
        render_json(value)
    }

    #[tool(
        name = "forget",
        description = "Soft-ban a conversation from future retrieval."
    )]
    fn forget_conversation(
        &self,
        Parameters(ProviderHashArgs { provider, hash_id }): Parameters<ProviderHashArgs>,
    ) -> std::result::Result<String, ErrorData> {
        let value = forget_conversation(
            &self.db_path,
            parse_provider(&provider).map_err(invalid_params)?,
            &hash_id,
        )
        .map_err(internal_error)?;
        self.invalidate_retrieval_cache();
        render_json(value)
    }

    #[tool(
        name = "delete-history",
        description = "Delete a provider-scoped conversation from local storage."
    )]
    fn delete_history(
        &self,
        Parameters(ProviderHashArgs { provider, hash_id }): Parameters<ProviderHashArgs>,
    ) -> std::result::Result<String, ErrorData> {
        let value = delete_history(
            &self.db_path,
            parse_provider(&provider).map_err(invalid_params)?,
            &hash_id,
        )
        .map_err(internal_error)?;
        self.invalidate_retrieval_cache();
        render_json(value)
    }

    #[tool(
        name = "clear-session",
        description = "Clear a provider-scoped session transcript while keeping indexes coherent."
    )]
    fn clear_session(
        &self,
        Parameters(ProviderHashArgs { provider, hash_id }): Parameters<ProviderHashArgs>,
    ) -> std::result::Result<String, ErrorData> {
        let value = clear_session(
            &self.db_path,
            parse_provider(&provider).map_err(invalid_params)?,
            &hash_id,
        )
        .map_err(internal_error)?;
        self.invalidate_retrieval_cache();
        render_json(value)
    }

    #[tool(
        name = "stats",
        description = "Return memory database counts and embedding totals."
    )]
    fn memory_stats(&self) -> std::result::Result<String, ErrorData> {
        render_json(memory_stats(&self.db_path).map_err(internal_error)?)
    }
}

#[tool_handler(
    name = "cli-memory",
    version = "0.4.0",
    instructions = "Local cross-CLI memory retrieval server."
)]
impl ServerHandler for CliMemoryMcpServer {}

/// Kill any other running cli-memory serve process to avoid CPU-draining duplicates.
/// Uses an exclusive PID file with retry-and-kill to guarantee a single running instance.
fn kill_orphaned_instances() {
    let current_pid = std::process::id();
    if let Ok(pid_dir) = crate::bootstrap::configured_data_dir() {
        let pid_file = pid_dir.join("server.pid");
        for _attempt in 0..5 {
            // Attempt exclusive creation (O_CREAT|O_EXCL is atomic on Unix)
            match std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&pid_file)
            {
                Ok(mut f) => {
                    // Atomically write our PID — file handle ensures no gap
                    use std::io::Write;
                    let _ = writeln!(f, "{current_pid}");
                    return;
                }
                Err(_) => {
                    // File exists — read old PID, kill it, retry
                    if let Ok(old_pid_str) = std::fs::read_to_string(&pid_file) {
                        if let Ok(old_pid) = old_pid_str.trim().parse::<u32>() {
                            if old_pid != current_pid {
                                let _ = std::process::Command::new("kill")
                                    .arg("-9")
                                    .arg(old_pid.to_string())
                                    .output();
                            }
                        }
                    }
                    let _ = std::fs::remove_file(&pid_file);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
        // Last resort
        let _ = std::fs::write(&pid_file, current_pid.to_string());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServeMode {
    Stdio,
    Shared,
}

impl ServeMode {
    fn enforces_singleton(self) -> bool {
        matches!(self, Self::Shared)
    }
}

fn serve(mode: ServeMode) -> Result<()> {
    if mode.enforces_singleton() {
        kill_orphaned_instances();
    }

    auto_refresh_on_startup()?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .context("failed to build tokio runtime for MCP server")?;

    runtime.block_on(async {
        let quit = CancellationToken::new();
        let server = CliMemoryMcpServer::new()?;

        let retrieval_cache = server.retrieval.clone();
        let db_path = server.db_path.clone();
        tokio::task::spawn_blocking(move || {
            if let Ok(storage) = Storage::open(&db_path) {
                if let Ok(service) = RetrievalService::from_storage(&storage) {
                    if let Ok(mut locked) = retrieval_cache.write() {
                        if locked.is_none() {
                            *locked = Some(service);
                        }
                    }
                }
            }
        });

        let service = server.serve_with_ct(stdio(), quit).await?;
        service.waiting().await?;
        Ok(())
    })
}

pub fn serve_stdio() -> Result<()> {
    serve(ServeMode::Stdio)
}

pub fn serve_shared() -> Result<()> {
    serve(ServeMode::Shared)
}

fn render_json(value: Value) -> std::result::Result<String, ErrorData> {
    serde_json::to_string_pretty(&value)
        .map_err(|error| ErrorData::internal_error(error.to_string(), None))
}

fn internal_error(error: anyhow::Error) -> ErrorData {
    ErrorData::internal_error(error.to_string(), None)
}

fn invalid_params(error: anyhow::Error) -> ErrorData {
    ErrorData::invalid_params(error.to_string(), None)
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ResumeConversationArgs {
    hash_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchConversationsArgs {
    query: String,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetContextBundleArgs {
    query: String,
    char_budget: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetRecentHistoryArgs {
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchHistoryArgs {
    query: String,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SaveMessageArgs {
    provider: String,
    conversation_id: String,
    message_id: String,
    role: String,
    content: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SaveConversationTurnArgs {
    provider: String,
    conversation_id: String,
    user_message: String,
    assistant_message: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ProviderHashArgs {
    provider: String,
    hash_id: String,
}

fn parse_provider(value: &str) -> Result<ProviderKind> {
    Ok(ProviderKind::from_slug(value)?)
}

fn parse_role(value: &str) -> Result<MessageRole> {
    match value {
        "system" => Ok(MessageRole::System),
        "user" => Ok(MessageRole::User),
        "assistant" => Ok(MessageRole::Assistant),
        "tool" => Ok(MessageRole::Tool),
        _ => anyhow::bail!("unknown message role: {value}"),
    }
}

fn role_slug(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::{
        model::{ClientJsonRpcMessage, ServerJsonRpcMessage},
        transport::{IntoTransport, Transport},
    };
    use std::{
        sync::{Arc, Mutex, OnceLock},
        time::Duration,
    };
    use tokio::io::duplex;

    fn env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    fn msg(raw: &str) -> ClientJsonRpcMessage {
        serde_json::from_str(raw).expect("invalid test message JSON")
    }

    fn init_request() -> ClientJsonRpcMessage {
        msg(
            r#"{
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "test-client", "version": "0.0.1" }
                }
            }"#,
        )
    }

    fn initialized_notification() -> ClientJsonRpcMessage {
        msg(r#"{ "jsonrpc": "2.0", "method": "notifications/initialized" }"#)
    }

    fn conv_search_request(id: u64) -> ClientJsonRpcMessage {
        serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "conv-search",
                "arguments": {
                    "query": "run the app",
                    "limit": 1
                }
            }
        }))
        .expect("conv-search request should serialize")
    }

    fn context_bundle_request(id: u64) -> ClientJsonRpcMessage {
        serde_json::from_value(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "context-bundle",
                "arguments": {
                    "query": "run the app",
                    "char_budget": 400
                }
            }
        }))
        .expect("context-bundle request should serialize")
    }

    struct TestEnvGuard {
        home: Option<std::ffi::OsString>,
        data_dir: Option<std::ffi::OsString>,
        model_path: Option<std::ffi::OsString>,
    }

    impl TestEnvGuard {
        fn set(home: &Path, data_dir: &Path, model_path: &Path) -> Self {
            let guard = Self {
                home: std::env::var_os("CLI_MEMORY_HOME"),
                data_dir: std::env::var_os("CLI_MEMORY_DATA_DIR"),
                model_path: std::env::var_os("CLI_MEMORY_MODEL_PATH"),
            };
            unsafe {
                std::env::set_var("CLI_MEMORY_HOME", home);
                std::env::set_var("CLI_MEMORY_DATA_DIR", data_dir);
                std::env::set_var("CLI_MEMORY_MODEL_PATH", model_path);
            }
            guard
        }
    }

    impl Drop for TestEnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.home {
                    Some(value) => std::env::set_var("CLI_MEMORY_HOME", value),
                    None => std::env::remove_var("CLI_MEMORY_HOME"),
                }
                match &self.data_dir {
                    Some(value) => std::env::set_var("CLI_MEMORY_DATA_DIR", value),
                    None => std::env::remove_var("CLI_MEMORY_DATA_DIR"),
                }
                match &self.model_path {
                    Some(value) => std::env::set_var("CLI_MEMORY_MODEL_PATH", value),
                    None => std::env::remove_var("CLI_MEMORY_MODEL_PATH"),
                }
            }
        }
    }

    async fn next_response(
        client: &mut impl Transport<rmcp::RoleClient>,
    ) -> ServerJsonRpcMessage {
        loop {
            let message = client.receive().await.expect("server response should arrive");
            if matches!(message, ServerJsonRpcMessage::Response(_)) {
                return message;
            }
        }
    }

    #[tokio::test]
    async fn conv_search_stays_available_across_multiple_tool_calls() {
        let _guard = env_lock().lock().expect("env lock should acquire");
        let home = tempfile::tempdir().expect("temporary directory should be created");
        let data_dir = tempfile::tempdir().expect("temporary data directory should be created");
        let model_dir = tempfile::tempdir().expect("temporary model directory should be created");
        let _env = TestEnvGuard::set(home.path(), data_dir.path(), model_dir.path());

        let copilot_session = home
            .path()
            .join(".copilot/session-state/mcp-copilot/events.jsonl");
        std::fs::create_dir_all(
            home.path().join(".copilot/session-state/mcp-copilot"),
        )
        .expect("Copilot session directory should be created");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/copilot/minimal-session.jsonl"
            ),
            &copilot_session,
        )
        .expect("Copilot fixture should be copied");

        auto_refresh_on_startup().expect("startup refresh should import the fixture");

        let (server_transport, client_transport) = duplex(16 * 1024);
        let quit = Arc::new(CancellationToken::new());
        let quit_for_server = quit.clone();
        let server = CliMemoryMcpServer::new().expect("server should build");
        let server_task = tokio::spawn(async move {
            let service = server
                .serve_with_ct(server_transport, quit_for_server.as_ref().clone())
                .await
                .expect("server should start");
            service.waiting().await.expect("server should keep serving");
        });

        let mut client = IntoTransport::<rmcp::RoleClient, _, _>::into_transport(client_transport);
        client
            .send(init_request())
            .await
            .expect("initialize request should send");
        let _ = next_response(&mut client).await;
        client
            .send(initialized_notification())
            .await
            .expect("initialized notification should send");

        client
            .send(conv_search_request(2))
            .await
            .expect("first conv-search request should send");
        let first = tokio::time::timeout(Duration::from_secs(5), next_response(&mut client))
            .await
            .expect("first conv-search response should not time out");
        let first_text = format!("{first:?}");
        assert!(first_text.contains("How do I run the app?"));

        client
            .send(conv_search_request(3))
            .await
            .expect("second conv-search request should send");
        let second = tokio::time::timeout(Duration::from_secs(5), next_response(&mut client))
            .await
            .expect("second conv-search response should not time out");
        let second_text = format!("{second:?}");
        assert!(second_text.contains("How do I run the app?"));

        quit.cancel();
        drop(client);
        server_task
            .await
            .expect("server task should join after cancellation");
    }

    #[tokio::test]
    async fn context_bundle_returns_results_on_initialized_connection() {
        let _guard = env_lock().lock().expect("env lock should acquire");
        let home = tempfile::tempdir().expect("temporary directory should be created");
        let data_dir = tempfile::tempdir().expect("temporary data directory should be created");
        let model_dir = tempfile::tempdir().expect("temporary model directory should be created");
        let _env = TestEnvGuard::set(home.path(), data_dir.path(), model_dir.path());

        let copilot_session = home
            .path()
            .join(".copilot/session-state/mcp-copilot/events.jsonl");
        std::fs::create_dir_all(home.path().join(".copilot/session-state/mcp-copilot"))
            .expect("Copilot session directory should be created");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/copilot/minimal-session.jsonl"
            ),
            &copilot_session,
        )
        .expect("Copilot fixture should be copied");

        auto_refresh_on_startup().expect("startup refresh should import the fixture");

        let (server_transport, client_transport) = duplex(16 * 1024);
        let quit = Arc::new(CancellationToken::new());
        let quit_for_server = quit.clone();
        let server = CliMemoryMcpServer::new().expect("server should build");
        let server_task = tokio::spawn(async move {
            let service = server
                .serve_with_ct(server_transport, quit_for_server.as_ref().clone())
                .await
                .expect("server should start");
            service.waiting().await.expect("server should keep serving");
        });

        let mut client = IntoTransport::<rmcp::RoleClient, _, _>::into_transport(client_transport);
        client
            .send(init_request())
            .await
            .expect("initialize request should send");
        let _ = next_response(&mut client).await;
        client
            .send(initialized_notification())
            .await
            .expect("initialized notification should send");

        client
            .send(context_bundle_request(2))
            .await
            .expect("context-bundle request should send");
        let response = tokio::time::timeout(Duration::from_secs(5), next_response(&mut client))
            .await
            .expect("context-bundle response should not time out");
        let response_text = format!("{response:?}");
        assert!(response_text.contains("How do I run the app?"));

        quit.cancel();
        drop(client);
        server_task
            .await
            .expect("server task should join after cancellation");
    }

    #[test]
    fn serve_mode_only_enforces_singleton_for_shared_mode() {
        assert!(!ServeMode::Stdio.enforces_singleton());
        assert!(ServeMode::Shared.enforces_singleton());
    }
}
