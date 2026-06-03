use cli_memory_core::{
    ProviderKind,
    models::{ConversationLocator, ConversationTranscript, MessageRole, TranscriptMessage},
};
use cli_memory_engine::Storage;

#[test]
fn health_check_returns_ok() {
    let status = cli_memory_app::doctor::DoctorStatus {
        db_ready: true,
        embedder_ready: true,
        vector_ready: true,
        detected_providers: vec!["codex".to_owned(), "claude".to_owned()],
        data_dir: "/tmp/data".to_owned(),
        db_path: "/tmp/data/db.sqlite3".to_owned(),
        active_conversations: 1,
        total_conversations: 2,
        total_messages: 4,
        total_embeddings: 4,
        total_checkpoints: 3,
        model_dir: "/tmp/data/models/potion-multilingual-128M".to_owned(),
    };
    let value = cli_memory_app::mcp::health_check(&status);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["db_ready"], true);
    assert_eq!(value["embedder_ready"], true);
    assert_eq!(value["vector_ready"], true);
    assert_eq!(value["detected_providers"][0], "codex");
}

#[test]
fn context_bundle_reads_from_storage() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");
    let storage = Storage::open(&database_path).expect("storage should open");
    storage.initialize().expect("schema should initialize");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Claude,
                conversation_id: "conv-2".to_owned(),
            },
            messages: vec![
                TranscriptMessage {
                    message_id: "m1".to_owned(),
                    role: MessageRole::User,
                    content: "Need semantic retrieval help".to_owned(),
                },
                TranscriptMessage {
                    message_id: "m2".to_owned(),
                    role: MessageRole::Assistant,
                    content: "We use turbovec for semantic retrieval.".to_owned(),
                },
            ],
        })
        .expect("transcript should save");

    let value = cli_memory_app::mcp::get_context_bundle(&database_path, "semantic retrieval", 400)
        .expect("context bundle should load");

    assert_eq!(value["status"], "ok");
    assert_eq!(value["query"], "semantic retrieval");
    assert_eq!(value["char_budget"], 400);
    let bundle = value["bundle"].as_str().expect("bundle should be a string");
    assert!(bundle.contains("[claude:conv-2]"));
    assert!(bundle.contains("user: Need semantic retrieval help"));
    assert!(bundle.contains("assistant: We use turbovec for semantic retrieval."));
    assert!(bundle.contains("turbovec"));
}

#[test]
fn context_bundle_rebuilds_when_stored_embeddings_use_stale_dimension() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");
    let storage = Storage::open(&database_path).expect("storage should open");
    storage.initialize().expect("schema should initialize");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Claude,
                conversation_id: "conv-stale".to_owned(),
            },
            messages: vec![
                TranscriptMessage {
                    message_id: "m1".to_owned(),
                    role: MessageRole::User,
                    content: "How do I rebuild stale embeddings?".to_owned(),
                },
                TranscriptMessage {
                    message_id: "m2".to_owned(),
                    role: MessageRole::Assistant,
                    content: "The retrieval index should rebuild stale embeddings.".to_owned(),
                },
            ],
        })
        .expect("transcript should save");
    storage
        .save_message_embedding(ProviderKind::Claude, "conv-stale", "m1", &vec![0.5; 256])
        .expect("stale embedding should save");

    let value = cli_memory_app::mcp::get_context_bundle(&database_path, "stale embeddings", 400)
        .expect("context bundle should fall back to re-embedding");

    assert_eq!(value["status"], "ok");
    let bundle = value["bundle"].as_str().expect("bundle should be a string");
    assert!(bundle.contains("[claude:conv-stale]"));
    assert!(bundle.contains("stale embeddings"));
}

#[test]
fn context_bundle_resolves_exact_resume_hash_queries() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");
    let storage = Storage::open(&database_path).expect("storage should open");
    storage.initialize().expect("schema should initialize");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Claude,
                conversation_id: "conv-hash".to_owned(),
            },
            messages: vec![
                TranscriptMessage {
                    message_id: "m1".to_owned(),
                    role: MessageRole::User,
                    content: "How do I find this exact conversation?".to_owned(),
                },
                TranscriptMessage {
                    message_id: "m2".to_owned(),
                    role: MessageRole::Assistant,
                    content: "Use the stable resume hash to fetch it.".to_owned(),
                },
            ],
        })
        .expect("transcript should save");

    let hash_id = cli_memory_core::derive_resume_hash(ProviderKind::Claude, "conv-hash");
    let value =
        cli_memory_app::mcp::get_context_bundle(&database_path, &hash_id, 400)
            .expect("context bundle should resolve exact hash queries");

    assert_eq!(value["status"], "ok");
    let bundle = value["bundle"].as_str().expect("bundle should be a string");
    assert!(bundle.contains("user: How do I find this exact conversation?"));
    assert!(bundle.contains("assistant: Use the stable resume hash to fetch it."));
}

#[test]
fn recent_history_and_stats_read_from_storage() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");
    let storage = Storage::open(&database_path).expect("storage should open");
    storage.initialize().expect("schema should initialize");
    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Codex,
                conversation_id: "conv-3".to_owned(),
            },
            messages: vec![TranscriptMessage {
                message_id: "m1".to_owned(),
                role: MessageRole::User,
                content: "Need recent history".to_owned(),
            }],
        })
        .expect("transcript should save");
    storage
        .save_message_embedding(
            ProviderKind::Codex,
            "conv-3",
            "m1",
            &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8],
        )
        .expect("embedding should save");

    let recent = cli_memory_app::mcp::get_recent_history(&database_path, 5)
        .expect("recent history should load");
    assert_eq!(recent["status"], "ok");
    assert_eq!(recent["messages"][0]["provider"], "codex");

    let stats = cli_memory_app::mcp::memory_stats(&database_path).expect("stats should load");
    assert_eq!(stats["status"], "ok");
    assert_eq!(stats["total_conversations"], 1);
    assert_eq!(stats["total_messages"], 1);
    assert_eq!(stats["total_embeddings"], 1);
}

#[test]
fn save_turn_and_resume_round_trip() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");
    let storage = Storage::open(&database_path).expect("storage should open");
    storage.initialize().expect("schema should initialize");

    cli_memory_app::mcp::save_conversation_turn(
        &database_path,
        ProviderKind::Claude,
        "conv-4",
        "hello",
        "world",
    )
    .expect("turn should save");

    let hash_id = cli_memory_core::derive_resume_hash(ProviderKind::Claude, "conv-4");
    let resumed = cli_memory_app::mcp::resume_conversation(&database_path, &hash_id)
        .expect("resume should load");
    assert_eq!(resumed["status"], "ok");
    let bundle = resumed["bundle"].as_str().expect("bundle should be a string");
    assert!(bundle.contains("user: hello"));
    assert!(bundle.contains("assistant: world"));
}

#[test]
fn resume_conversation_includes_middle_context_bundle() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");
    let storage = Storage::open(&database_path).expect("storage should open");
    storage.initialize().expect("schema should initialize");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Codex,
                conversation_id: "conv-middle".to_owned(),
            },
            messages: vec![
                TranscriptMessage {
                    message_id: "m1".to_owned(),
                    role: MessageRole::User,
                    content: "First prompt: wire resume output.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "m2".to_owned(),
                    role: MessageRole::Assistant,
                    content: "First reply: I will inspect the current flow.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "m3".to_owned(),
                    role: MessageRole::User,
                    content: "Middle prompt: use context bundle for the skipped middle discussion."
                        .to_owned(),
                },
                TranscriptMessage {
                    message_id: "m4".to_owned(),
                    role: MessageRole::Assistant,
                    content: "Middle reply: the context bundle should retrieve the middle discussion."
                        .to_owned(),
                },
                TranscriptMessage {
                    message_id: "m5".to_owned(),
                    role: MessageRole::Tool,
                    content: "exec_command: cargo test -p cli-memory-app".to_owned(),
                },
                TranscriptMessage {
                    message_id: "m6".to_owned(),
                    role: MessageRole::User,
                    content: "Latest prompt: finish resume with middle context.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "m7".to_owned(),
                    role: MessageRole::Assistant,
                    content: "Latest reply: resume now includes middle context.".to_owned(),
                },
            ],
        })
        .expect("transcript should save");

    let hash_id = cli_memory_core::derive_resume_hash(ProviderKind::Codex, "conv-middle");
    let resumed = cli_memory_app::mcp::resume_conversation(&database_path, &hash_id)
        .expect("resume should load");

    assert_eq!(resumed["status"], "ok");
    let bundle = resumed["bundle"].as_str().expect("bundle should be a string");
    assert!(bundle.contains("user: First prompt: wire resume output."));
    assert!(bundle.contains("assistant: First reply: I will inspect the current flow."));
    assert!(bundle.contains("tool: exec_command: cargo test -p cli-memory-app"));
    assert!(bundle.contains("middle_context:"));
    assert!(bundle.contains("[codex:conv-middle] user: Middle prompt: use context bundle for the skipped middle discussion."));
    assert!(bundle.contains("[codex:conv-middle] assistant: Middle reply: the context bundle should retrieve the middle discussion."));
    assert!(bundle.contains("user: Latest prompt: finish resume with middle context."));
    assert!(bundle.contains("assistant: Latest reply: resume now includes middle context."));
}
