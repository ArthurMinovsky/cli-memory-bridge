use chrono::{TimeZone, Utc};
use cli_memory_core::ProviderKind;
use cli_memory_core::{
    derive_resume_hash,
    models::{ConversationLocator, ConversationTranscript, MessageRole, TranscriptMessage},
};
use cli_memory_engine::{Checkpoint, Storage};

#[test]
fn open_initialize_save_and_list_checkpoint_round_trips_source_path_and_fingerprint() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");

    let checkpoint = Checkpoint {
        provider: ProviderKind::Codex,
        source_path: "/imports/session-a.jsonl".to_owned(),
        fingerprint: "sha256:abc123".to_owned(),
        updated_at: Utc
            .with_ymd_and_hms(2026, 5, 24, 8, 0, 0)
            .single()
            .expect("timestamp should be valid"),
    };

    storage
        .save_checkpoint(&checkpoint)
        .expect("checkpoint should save successfully");

    let checkpoints = storage
        .list_checkpoints()
        .expect("saved checkpoints should be listed");

    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].provider, ProviderKind::Codex);
    assert_eq!(checkpoints[0].source_path, checkpoint.source_path);
    assert_eq!(checkpoints[0].fingerprint, checkpoint.fingerprint);
    assert_eq!(checkpoints[0].updated_at, checkpoint.updated_at);
}

#[test]
fn save_checkpoint_updates_existing_provider_and_source_path() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");

    let original = Checkpoint {
        provider: ProviderKind::Claude,
        source_path: "/imports/session-b.jsonl".to_owned(),
        fingerprint: "sha256:old".to_owned(),
        updated_at: Utc
            .with_ymd_and_hms(2026, 5, 24, 9, 0, 0)
            .single()
            .expect("timestamp should be valid"),
    };

    let updated = Checkpoint {
        provider: ProviderKind::Claude,
        source_path: original.source_path.clone(),
        fingerprint: "sha256:new".to_owned(),
        updated_at: Utc
            .with_ymd_and_hms(2026, 5, 24, 10, 30, 0)
            .single()
            .expect("timestamp should be valid"),
    };

    storage
        .save_checkpoint(&original)
        .expect("original checkpoint should save successfully");

    let original_id = storage
        .list_checkpoints()
        .expect("original checkpoint should be listed")[0]
        .id;

    storage
        .save_checkpoint(&updated)
        .expect("updated checkpoint should save successfully");

    let checkpoints = storage
        .list_checkpoints()
        .expect("saved checkpoints should be listed");

    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].id, original_id);
    assert_eq!(checkpoints[0].provider, ProviderKind::Claude);
    assert_eq!(checkpoints[0].source_path, updated.source_path);
    assert_eq!(checkpoints[0].fingerprint, updated.fingerprint);
    assert_eq!(checkpoints[0].updated_at, updated.updated_at);
}

#[test]
fn checkpoints_persist_after_reopen() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    {
        let storage = Storage::open(&database_path).expect("storage should open");
        storage
            .initialize()
            .expect("schema should initialize successfully");

        let checkpoint = Checkpoint {
            provider: ProviderKind::Codex,
            source_path: "/imports/session-c.jsonl".to_owned(),
            fingerprint: "sha256:persist".to_owned(),
            updated_at: Utc
                .with_ymd_and_hms(2026, 5, 24, 11, 45, 0)
                .single()
                .expect("timestamp should be valid"),
        };

        storage
            .save_checkpoint(&checkpoint)
            .expect("checkpoint should save successfully");
    }

    let reopened = Storage::open(&database_path).expect("storage should reopen");
    let checkpoints = reopened
        .list_checkpoints()
        .expect("saved checkpoints should still be listed");

    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].provider, ProviderKind::Codex);
    assert_eq!(checkpoints[0].source_path, "/imports/session-c.jsonl");
    assert_eq!(checkpoints[0].fingerprint, "sha256:persist");
}

#[test]
fn initialize_is_idempotent_and_sets_schema_version() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");
    storage
        .initialize()
        .expect("schema should initialize successfully on rerun");

    assert_eq!(
        storage
            .schema_version()
            .expect("schema version should load"),
        1
    );
}

#[test]
fn forgotten_conversations_are_excluded_from_active_message_and_resume_views() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Codex,
                conversation_id: "conv-1".to_owned(),
            },
            messages: vec![TranscriptMessage {
                message_id: "m1".to_owned(),
                role: MessageRole::User,
                content: "forget me".to_owned(),
            }],
        })
        .expect("transcript should save");
    storage
        .save_conversation_state(
            ProviderKind::Codex,
            "conv-1",
            "/imports/session.jsonl",
            "file:123:456",
        )
        .expect("conversation state should save");

    let hash_id = derive_resume_hash(ProviderKind::Codex, "conv-1");
    assert!(storage
        .forget_conversation(ProviderKind::Codex, &hash_id)
        .expect("forget should succeed"));

    assert!(storage
        .list_messages()
        .expect("messages should list")
        .is_empty());
    assert!(storage
        .resume_bundle(&hash_id)
        .expect("resume should query")
        .is_none());
    assert!(storage
        .search_conversations("forget", 10)
        .expect("search should query")
        .is_empty());
}

#[test]
fn resume_bundle_preserves_numeric_message_order() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");

    let messages = (1..=10)
        .map(|index| TranscriptMessage {
            message_id: format!("msg-{index}"),
            role: if index % 2 == 0 {
                MessageRole::Assistant
            } else {
                MessageRole::User
            },
            content: format!("line {index}"),
        })
        .collect::<Vec<_>>();

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Codex,
                conversation_id: "conv-ordered".to_owned(),
            },
            messages,
        })
        .expect("transcript should save");

    let hash_id = derive_resume_hash(ProviderKind::Codex, "conv-ordered");
    let bundle = storage
        .resume_bundle(&hash_id)
        .expect("resume should query")
        .expect("resume bundle should exist");

    let line_2 = bundle.find("line 2").expect("line 2 should exist");
    let line_10 = bundle.find("line 10").expect("line 10 should exist");
    assert!(line_2 < line_10);
}

#[test]
fn resume_bundle_extracts_opening_latest_and_signal_messages() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Codex,
                conversation_id: "conv-extract".to_owned(),
            },
            messages: vec![
                TranscriptMessage {
                    message_id: "msg-0".to_owned(),
                    role: MessageRole::User,
                    content: "# AGENTS.md instructions for /Users/aminovsky\n<INSTRUCTIONS>noise</INSTRUCTIONS>\n<environment_context>noise</environment_context>".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-1".to_owned(),
                    role: MessageRole::User,
                    content: "First prompt: diagnose import noise.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-2".to_owned(),
                    role: MessageRole::Assistant,
                    content: "First reply: I will inspect the importers.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-3".to_owned(),
                    role: MessageRole::User,
                    content: "Middle prompt that should not be resumed.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-4".to_owned(),
                    role: MessageRole::Assistant,
                    content: "Middle reply that should not be resumed.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-5".to_owned(),
                    role: MessageRole::Tool,
                    content: "exec_command: cargo test -p cli-memory-engine".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-6".to_owned(),
                    role: MessageRole::Tool,
                    content: "exec_command: cat /Users/aminovsky/.agents/skills/test-driven-development/SKILL.md".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-7".to_owned(),
                    role: MessageRole::Tool,
                    content: "write_stdin: write_stdin".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-8".to_owned(),
                    role: MessageRole::Assistant,
                    content: "plan: tighten extraction tests".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-9".to_owned(),
                    role: MessageRole::User,
                    content: "Latest prompt: implement resume extraction.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-10".to_owned(),
                    role: MessageRole::Tool,
                    content: "skill: test-driven-development".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-11".to_owned(),
                    role: MessageRole::Assistant,
                    content: "Latest reply: resume extraction is implemented.".to_owned(),
                },
            ],
        })
        .expect("transcript should save");

    let hash_id = derive_resume_hash(ProviderKind::Codex, "conv-extract");
    let bundle = storage
        .resume_bundle(&hash_id)
        .expect("resume should query")
        .expect("resume bundle should exist");
    let sections = storage
        .resume_sections(&hash_id)
        .expect("resume sections should query")
        .expect("resume sections should exist");

    assert!(!bundle.contains("AGENTS.md instructions"));
    assert!(!bundle.contains("<environment_context>"));
    assert!(bundle.contains("user: First prompt: diagnose import noise."));
    assert!(bundle.contains("assistant: First reply: I will inspect the importers."));
    assert!(!bundle.contains("Middle prompt that should not be resumed."));
    assert!(!bundle.contains("Middle reply that should not be resumed."));
    assert!(bundle.contains("tool: exec_command: cargo test -p cli-memory-engine"));
    assert!(!bundle.contains("SKILL.md"));
    assert!(!bundle.contains("write_stdin"));
    assert!(bundle.contains("assistant: plan: tighten extraction tests"));
    assert!(bundle.contains("user: Latest prompt: implement resume extraction."));
    assert!(bundle.contains("tool: skill: test-driven-development"));
    assert!(bundle.contains("assistant: Latest reply: resume extraction is implemented."));

    assert_eq!(sections.opening.len(), 2);
    assert_eq!(sections.signals.len(), 2);
    assert_eq!(sections.middle.len(), 2);
    assert_eq!(sections.latest.len(), 3);
    assert_eq!(
        sections.middle[0].content,
        "Middle prompt that should not be resumed."
    );
    assert_eq!(
        sections.middle[1].content,
        "Middle reply that should not be resumed."
    );
}

#[test]
fn search_conversations_matches_extracted_conversation_bundles() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Codex,
                conversation_id: "conv-search-extract".to_owned(),
            },
            messages: vec![
                TranscriptMessage {
                    message_id: "msg-1".to_owned(),
                    role: MessageRole::User,
                    content: "First prompt: build content extraction.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-2".to_owned(),
                    role: MessageRole::Assistant,
                    content: "First reply: I will focus on resume.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-3".to_owned(),
                    role: MessageRole::Tool,
                    content: "exec_command: cargo test extraction".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-4".to_owned(),
                    role: MessageRole::User,
                    content: "Latest prompt: wire conv search to bundles.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-5".to_owned(),
                    role: MessageRole::Assistant,
                    content: "Latest reply: conv search now uses extracted bundles.".to_owned(),
                },
            ],
        })
        .expect("transcript should save");

    let results = storage
        .search_conversations("cargo extraction", 10)
        .expect("search should query");

    assert_eq!(results.len(), 1);
    assert!(results[0].contains("[codex:conv-search-extract]"));
    assert!(results[0].contains("exec_command: cargo test extraction"));
    assert!(results[0].contains("Latest reply: conv search now uses extracted bundles."));
}

#[test]
fn search_conversations_truncates_unicode_bundles_on_char_boundaries() {
    let tempdir = tempfile::tempdir().expect("temporary directory should be created");
    let database_path = tempdir.path().join("engine.sqlite3");

    let storage = Storage::open(&database_path).expect("storage should open");
    storage
        .initialize()
        .expect("schema should initialize successfully");

    storage
        .save_transcript(&ConversationTranscript {
            locator: ConversationLocator {
                provider: ProviderKind::Codex,
                conversation_id: "conv-unicode".to_owned(),
            },
            messages: vec![
                TranscriptMessage {
                    message_id: "msg-1".to_owned(),
                    role: MessageRole::User,
                    content: "First prompt: unicode truncation search.".to_owned(),
                },
                TranscriptMessage {
                    message_id: "msg-2".to_owned(),
                    role: MessageRole::Assistant,
                    content: "回答".repeat(400),
                },
            ],
        })
        .expect("transcript should save");

    let results = storage
        .search_conversations("unicode", 10)
        .expect("search should query");

    assert_eq!(results.len(), 1);
    assert!(results[0].contains("[codex:conv-unicode]"));
    assert!(results[0].ends_with("..."));
}
