use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use cli_memory_core::{
    models::{ConversationTranscript, MessageRole},
    ProviderKind,
};
use rusqlite::{params, types::Type, Connection};
use serde_json::Value;

use crate::checkpoints::Checkpoint;

pub struct Storage {
    connection: Connection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointRow {
    pub id: i64,
    pub provider: ProviderKind,
    pub source_path: String,
    pub fingerprint: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageRow {
    pub provider: ProviderKind,
    pub conversation_id: String,
    pub message_id: String,
    pub role: MessageRole,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EmbeddedMessageRow {
    pub provider: ProviderKind,
    pub conversation_id: String,
    pub message_id: String,
    pub role: MessageRole,
    pub content: String,
    pub embedding: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationStateRow {
    pub provider: ProviderKind,
    pub conversation_id: String,
    pub source_path: String,
    pub source_fingerprint: String,
    pub imported_at: DateTime<Utc>,
    pub forgotten_at: Option<DateTime<Utc>>,
    pub ban_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLocationRow {
    pub provider: ProviderKind,
    pub source_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ConversationContentLine {
    message_id: String,
    role: MessageRole,
    content: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeSections {
    pub opening: Vec<MessageRow>,
    pub signals: Vec<MessageRow>,
    pub middle: Vec<MessageRow>,
    pub latest: Vec<MessageRow>,
}

impl Storage {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open(path).context("failed to open SQLite storage")?;
        let storage = Self { connection };
        storage.initialize()?;
        Ok(storage)
    }

    pub fn initialize(&self) -> Result<()> {
        self.connection
            .execute_batch(include_str!("schema.sql"))
            .context("failed to initialize SQLite schema")
    }

    pub fn save_checkpoint(&self, checkpoint: &Checkpoint) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO checkpoints (provider, source_path, fingerprint, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(provider, source_path) DO UPDATE SET
                     fingerprint = excluded.fingerprint,
                     updated_at = excluded.updated_at",
                params![
                    checkpoint.provider.as_slug(),
                    &checkpoint.source_path,
                    &checkpoint.fingerprint,
                    checkpoint.updated_at.to_rfc3339(),
                ],
            )
            .context("failed to save checkpoint")?;

        Ok(())
    }

    pub fn list_checkpoints(&self) -> Result<Vec<CheckpointRow>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT id, provider, source_path, fingerprint, updated_at
                 FROM checkpoints
                 ORDER BY provider ASC, source_path ASC",
            )
            .context("failed to prepare checkpoint listing query")?;

        let rows = statement
            .query_map([], |row| {
                let provider_slug: String = row.get(1)?;
                let provider = ProviderKind::from_slug(&provider_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(1, Type::Text, Box::new(error))
                })?;

                let updated_at = parse_updated_at(row.get::<_, String>(4)?)?;

                Ok(CheckpointRow {
                    id: row.get(0)?,
                    provider,
                    source_path: row.get(2)?,
                    fingerprint: row.get(3)?,
                    updated_at,
                })
            })
            .context("failed to query checkpoints")?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read checkpoint rows")
    }

    pub fn save_transcript(&self, transcript: &ConversationTranscript) -> Result<()> {
        let provider = transcript.locator.provider.as_slug();
        let conversation_id = &transcript.locator.conversation_id;
        let resume_hash = transcript.resume_hash();
        let imported_at = Utc::now().to_rfc3339();

        self.connection
            .execute(
                "INSERT INTO conversations (provider, conversation_id, resume_hash, imported_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(provider, conversation_id) DO UPDATE SET
                     resume_hash = excluded.resume_hash,
                     imported_at = excluded.imported_at",
                params![provider, conversation_id, resume_hash, imported_at],
            )
            .context("failed to save conversation")?;

        for message in &transcript.messages {
            self.connection
                .execute(
                    "INSERT INTO messages (provider, conversation_id, message_id, role, content)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(provider, conversation_id, message_id) DO UPDATE SET
                         role = excluded.role,
                         content = excluded.content",
                    params![
                        provider,
                        conversation_id,
                        &message.message_id,
                        message_role_slug(message.role),
                        &message.content,
                    ],
                )
                .with_context(|| {
                    format!(
                        "failed to save message {} for {}:{}",
                        message.message_id, provider, conversation_id
                    )
                })?;
        }

        Ok(())
    }

    pub fn save_conversation_state(
        &self,
        provider: ProviderKind,
        conversation_id: &str,
        source_path: &str,
        source_fingerprint: &str,
    ) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO conversation_states
                    (provider, conversation_id, source_path, source_fingerprint, imported_at, forgotten_at, ban_reason)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL)
                 ON CONFLICT(provider, conversation_id) DO UPDATE SET
                    source_path = excluded.source_path,
                    source_fingerprint = excluded.source_fingerprint,
                    imported_at = excluded.imported_at",
                params![
                    provider.as_slug(),
                    conversation_id,
                    source_path,
                    source_fingerprint,
                    Utc::now().to_rfc3339(),
                ],
            )
            .context("failed to save conversation state")?;

        Ok(())
    }

    pub fn forget_conversation(&self, provider: ProviderKind, resume_hash: &str) -> Result<bool> {
        let conversation = self.connection.query_row(
            "SELECT conversation_id FROM conversations WHERE provider = ?1 AND resume_hash = ?2",
            params![provider.as_slug(), resume_hash],
            |row| row.get::<_, String>(0),
        );

        let conversation_id = match conversation {
            Ok(value) => value,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(false),
            Err(error) => return Err(error).context("failed to resolve conversation for forget"),
        };

        self.connection
            .execute(
                "INSERT INTO conversation_states
                    (provider, conversation_id, source_path, source_fingerprint, imported_at, forgotten_at, ban_reason)
                 VALUES (
                    ?1,
                    ?2,
                    COALESCE((SELECT source_path FROM conversation_states WHERE provider = ?1 AND conversation_id = ?2), ''),
                    COALESCE((SELECT source_fingerprint FROM conversation_states WHERE provider = ?1 AND conversation_id = ?2), ''),
                    COALESCE((SELECT imported_at FROM conversation_states WHERE provider = ?1 AND conversation_id = ?2), ?3),
                    ?4,
                    ?5
                 )
                 ON CONFLICT(provider, conversation_id) DO UPDATE SET
                    forgotten_at = excluded.forgotten_at,
                    ban_reason = excluded.ban_reason",
                params![
                    provider.as_slug(),
                    &conversation_id,
                    Utc::now().to_rfc3339(),
                    Utc::now().to_rfc3339(),
                    "user-forget",
                ],
            )
            .context("failed to mark conversation as forgotten")?;

        Ok(true)
    }

    pub fn is_conversation_forgotten(
        &self,
        provider: ProviderKind,
        conversation_id: &str,
    ) -> Result<bool> {
        let forgotten_at: Option<String> = self
            .connection
            .query_row(
                "SELECT forgotten_at FROM conversation_states WHERE provider = ?1 AND conversation_id = ?2",
                params![provider.as_slug(), conversation_id],
                |row| row.get(0),
            )
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })
            .context("failed to read conversation state")?;

        Ok(forgotten_at.is_some())
    }

    pub fn count_conversations(&self) -> Result<i64> {
        self.connection
            .query_row("SELECT COUNT(*) FROM conversations", [], |row| row.get(0))
            .context("failed to count conversations")
    }

    pub fn conversation_exists(
        &self,
        provider: ProviderKind,
        conversation_id: &str,
    ) -> Result<bool> {
        let count: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*)
                 FROM conversations
                 WHERE provider = ?1 AND conversation_id = ?2",
                params![provider.as_slug(), conversation_id],
                |row| row.get(0),
            )
            .context("failed to check whether conversation exists")?;

        Ok(count > 0)
    }

    pub fn count_active_conversations(&self) -> Result<i64> {
        self.connection
            .query_row(
                "SELECT COUNT(*)
                 FROM conversations c
                 LEFT JOIN conversation_states cs
                    ON cs.provider = c.provider AND cs.conversation_id = c.conversation_id
                 WHERE cs.forgotten_at IS NULL",
                [],
                |row| row.get(0),
            )
            .context("failed to count active conversations")
    }

    pub fn count_messages(&self) -> Result<i64> {
        self.connection
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
            .context("failed to count messages")
    }

    pub fn count_message_embeddings(&self) -> Result<i64> {
        self.connection
            .query_row("SELECT COUNT(*) FROM message_embeddings", [], |row| {
                row.get(0)
            })
            .context("failed to count message embeddings")
    }

    pub fn schema_version(&self) -> Result<i64> {
        let raw: String = self
            .connection
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .context("failed to read schema version")?;
        raw.parse::<i64>()
            .context("schema version is not a valid integer")
    }

    pub fn list_messages(&self) -> Result<Vec<MessageRow>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT m.provider, m.conversation_id, m.message_id, m.role, m.content
                 FROM messages m
                 LEFT JOIN conversation_states cs
                    ON cs.provider = m.provider AND cs.conversation_id = m.conversation_id
                 WHERE cs.forgotten_at IS NULL
                 ORDER BY m.provider ASC, m.conversation_id ASC, m.message_id ASC",
            )
            .context("failed to prepare message listing query")?;

        let rows = statement
            .query_map([], |row| {
                let provider_slug: String = row.get(0)?;
                let provider = ProviderKind::from_slug(&provider_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error))
                })?;

                let role_slug: String = row.get(3)?;
                let role = parse_message_role(&role_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(error))
                })?;

                Ok(MessageRow {
                    provider,
                    conversation_id: row.get(1)?,
                    message_id: row.get(2)?,
                    role,
                    content: row.get(4)?,
                })
            })
            .context("failed to query messages")?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read messages")
    }

    pub fn list_recent_messages(&self, limit: usize) -> Result<Vec<MessageRow>> {
        let limit = i64::try_from(limit).context("recent message limit is too large")?;
        let mut statement = self
            .connection
            .prepare(
                "SELECT m.provider, m.conversation_id, m.message_id, m.role, m.content
                 FROM messages m
                 LEFT JOIN conversation_states cs
                    ON cs.provider = m.provider AND cs.conversation_id = m.conversation_id
                 WHERE cs.forgotten_at IS NULL
                 ORDER BY m.id DESC
                 LIMIT ?1",
            )
            .context("failed to prepare recent message listing query")?;

        let rows = statement
            .query_map(params![limit], |row| {
                let provider_slug: String = row.get(0)?;
                let provider = ProviderKind::from_slug(&provider_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error))
                })?;

                let role_slug: String = row.get(3)?;
                let role = parse_message_role(&role_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(error))
                })?;

                Ok(MessageRow {
                    provider,
                    conversation_id: row.get(1)?,
                    message_id: row.get(2)?,
                    role,
                    content: row.get(4)?,
                })
            })
            .context("failed to query recent messages")?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read recent messages")
    }

    pub fn save_message(
        &self,
        provider: ProviderKind,
        conversation_id: &str,
        message_id: &str,
        role: MessageRole,
        content: &str,
    ) -> Result<()> {
        let resume_hash = cli_memory_core::derive_resume_hash(provider, conversation_id);
        self.connection
            .execute(
                "INSERT INTO conversations (provider, conversation_id, resume_hash, imported_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(provider, conversation_id) DO UPDATE SET
                    resume_hash = excluded.resume_hash",
                params![
                    provider.as_slug(),
                    conversation_id,
                    resume_hash,
                    Utc::now().to_rfc3339(),
                ],
            )
            .context("failed to upsert conversation while saving message")?;

        self.connection
            .execute(
                "INSERT INTO messages (provider, conversation_id, message_id, role, content)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(provider, conversation_id, message_id) DO UPDATE SET
                    role = excluded.role,
                    content = excluded.content",
                params![
                    provider.as_slug(),
                    conversation_id,
                    message_id,
                    message_role_slug(role),
                    content,
                ],
            )
            .context("failed to save message row")?;

        Ok(())
    }

    pub fn save_message_embedding(
        &self,
        provider: ProviderKind,
        conversation_id: &str,
        message_id: &str,
        embedding: &[f32],
    ) -> Result<()> {
        let embedding_json =
            serde_json::to_string(embedding).context("failed to serialize embedding vector")?;
        self.connection
            .execute(
                "INSERT INTO message_embeddings (provider, conversation_id, message_id, embedding_json)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(provider, conversation_id, message_id) DO UPDATE SET
                    embedding_json = excluded.embedding_json",
                params![
                    provider.as_slug(),
                    conversation_id,
                    message_id,
                    embedding_json,
                ],
            )
            .context("failed to save message embedding")?;

        Ok(())
    }

    pub fn list_embedded_messages(&self) -> Result<Vec<EmbeddedMessageRow>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT m.provider, m.conversation_id, m.message_id, m.role, m.content, me.embedding_json
                 FROM messages m
                 JOIN message_embeddings me
                    ON me.provider = m.provider
                   AND me.conversation_id = m.conversation_id
                   AND me.message_id = m.message_id
                 LEFT JOIN conversation_states cs
                    ON cs.provider = m.provider AND cs.conversation_id = m.conversation_id
                 WHERE cs.forgotten_at IS NULL
                 ORDER BY m.provider ASC, m.conversation_id ASC, m.message_id ASC",
            )
            .context("failed to prepare embedded message listing query")?;

        let rows = statement
            .query_map([], |row| {
                let provider_slug: String = row.get(0)?;
                let provider = ProviderKind::from_slug(&provider_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error))
                })?;

                let role_slug: String = row.get(3)?;
                let role = parse_message_role(&role_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(error))
                })?;
                let embedding_json: String = row.get(5)?;
                let embedding = parse_embedding(&embedding_json).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(5, Type::Text, Box::new(error))
                })?;

                Ok(EmbeddedMessageRow {
                    provider,
                    conversation_id: row.get(1)?,
                    message_id: row.get(2)?,
                    role,
                    content: row.get(4)?,
                    embedding,
                })
            })
            .context("failed to query embedded messages")?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read embedded messages")
    }

    pub fn resume_bundle(&self, resume_hash: &str) -> Result<Option<String>> {
        let Some((_provider, _conversation_id, messages)) =
            self.load_resume_conversation_messages(resume_hash)?
        else {
            return Ok(None);
        };

        Ok(render_extracted_conversation_bundle(&messages))
    }

    pub fn resume_sections(&self, resume_hash: &str) -> Result<Option<ResumeSections>> {
        let Some((provider, conversation_id, messages)) =
            self.load_resume_conversation_messages(resume_hash)?
        else {
            return Ok(None);
        };

        let selection = extract_resume_selection(&messages);
        Ok(Some(ResumeSections {
            opening: render_message_rows(&provider, &conversation_id, &messages, &selection.opening),
            signals: render_message_rows(&provider, &conversation_id, &messages, &selection.signals),
            middle: render_message_rows(&provider, &conversation_id, &messages, &selection.middle),
            latest: render_message_rows(&provider, &conversation_id, &messages, &selection.latest),
        }))
    }

    pub fn search_conversations(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        let bundles = self.matching_conversation_bundles(query)?;
        if limit == 0 {
            return Ok(Vec::new());
        }

        Ok(bundles
            .into_iter()
            .take(limit)
            .map(|(provider, conversation_id, bundle)| {
                format!(
                    "[{provider}:{conversation_id}] {}",
                    compact_search_bundle(&bundle)
                )
            })
            .collect())
    }

    pub fn search_conversation_bundles(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        let bundles = self.matching_conversation_bundles(query)?;
        if limit == 0 {
            return Ok(Vec::new());
        }

        Ok(bundles
            .into_iter()
            .take(limit)
            .map(|(provider, conversation_id, bundle)| {
                format!("[{provider}:{conversation_id}]\n{bundle}")
            })
            .collect())
    }

    fn matching_conversation_bundles(
        &self,
        query: &str,
    ) -> Result<Vec<(String, String, String)>> {
        let terms = query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect::<Vec<_>>();
        if terms.is_empty() {
            return Ok(Vec::new());
        }

        let mut statement = self
            .connection
            .prepare(
                "SELECT m.provider, m.conversation_id, m.message_id, m.role, m.content
                 FROM messages m
                 LEFT JOIN conversation_states cs
                    ON cs.provider = m.provider AND cs.conversation_id = m.conversation_id
                 WHERE cs.forgotten_at IS NULL
                 ORDER BY m.provider ASC, m.conversation_id ASC, m.id ASC",
            )
            .context("failed to prepare conversation search query")?;

        let rows = statement
            .query_map([], |row| {
                let role_slug: String = row.get(3)?;
                let role = parse_message_role(&role_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(error))
                })?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    ConversationContentLine {
                        message_id: row.get(2)?,
                        role,
                        content: row.get(4)?,
                    },
                ))
            })
            .context("failed to query conversation search results")?;

        let mut conversations = BTreeMap::new();
        for row in rows {
            let (provider, conversation_id, message) = row?;
            conversations
                .entry((provider, conversation_id))
                .or_insert_with(Vec::new)
                .push(message);
        }

        let mut results = Vec::new();
        for ((provider, conversation_id), messages) in conversations {
            let Some(bundle) = render_extracted_conversation_bundle(&messages) else {
                continue;
            };
            let searchable = bundle.to_lowercase();
            if !terms.iter().all(|term| searchable.contains(term)) {
                continue;
            }

            results.push((provider, conversation_id, bundle));
        }

        Ok(results)
    }

    pub fn conversation_states(&self) -> Result<Vec<ConversationStateRow>> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT provider, conversation_id, source_path, source_fingerprint, imported_at, forgotten_at, ban_reason
                 FROM conversation_states
                 ORDER BY provider ASC, conversation_id ASC",
            )
            .context("failed to prepare conversation state query")?;

        let rows = statement
            .query_map([], |row| {
                let provider_slug: String = row.get(0)?;
                let provider = ProviderKind::from_slug(&provider_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error))
                })?;

                let imported_at = parse_updated_at(row.get::<_, String>(4)?)?;
                let forgotten_at = parse_optional_updated_at(row.get::<_, Option<String>>(5)?)?;

                Ok(ConversationStateRow {
                    provider,
                    conversation_id: row.get(1)?,
                    source_path: row.get(2)?,
                    source_fingerprint: row.get(3)?,
                    imported_at,
                    forgotten_at,
                    ban_reason: row.get(6)?,
                })
            })
            .context("failed to query conversation states")?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read conversation state rows")
    }

    pub fn known_source_locations(&self) -> Result<Vec<SourceLocationRow>> {
        use std::collections::BTreeSet;

        let mut seen = BTreeSet::new();
        let mut rows = Vec::new();
        for checkpoint in self.list_checkpoints()? {
            let slug = checkpoint.provider.as_slug().to_owned();
            let source_path = checkpoint.source_path;
            if seen.insert((slug, source_path.clone())) {
                rows.push(SourceLocationRow {
                    provider: checkpoint.provider,
                    source_path,
                });
            }
        }
        for state in self.conversation_states()? {
            if state.source_path.is_empty() {
                continue;
            }
            let slug = state.provider.as_slug().to_owned();
            let source_path = state.source_path;
            if seen.insert((slug, source_path.clone())) {
                rows.push(SourceLocationRow {
                    provider: state.provider,
                    source_path,
                });
            }
        }

        Ok(rows)
    }

    pub fn delete_history(&self, provider: ProviderKind, resume_hash: &str) -> Result<bool> {
        let conversation = self.connection.query_row(
            "SELECT conversation_id FROM conversations WHERE provider = ?1 AND resume_hash = ?2",
            params![provider.as_slug(), resume_hash],
            |row| row.get::<_, String>(0),
        );

        let conversation_id = match conversation {
            Ok(value) => value,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(false),
            Err(error) => return Err(error).context("failed to resolve conversation for delete"),
        };

        self.connection
            .execute(
                "DELETE FROM message_embeddings WHERE provider = ?1 AND conversation_id = ?2",
                params![provider.as_slug(), &conversation_id],
            )
            .context("failed to delete message embeddings")?;
        self.connection
            .execute(
                "DELETE FROM messages WHERE provider = ?1 AND conversation_id = ?2",
                params![provider.as_slug(), &conversation_id],
            )
            .context("failed to delete messages")?;
        self.connection
            .execute(
                "DELETE FROM conversation_states WHERE provider = ?1 AND conversation_id = ?2",
                params![provider.as_slug(), &conversation_id],
            )
            .context("failed to delete conversation state")?;
        self.connection
            .execute(
                "DELETE FROM conversations WHERE provider = ?1 AND conversation_id = ?2",
                params![provider.as_slug(), &conversation_id],
            )
            .context("failed to delete conversation")?;

        Ok(true)
    }

    pub fn clear_session(&self, provider: ProviderKind, resume_hash: &str) -> Result<bool> {
        self.delete_history(provider, resume_hash)
    }

    fn load_resume_conversation_messages(
        &self,
        resume_hash: &str,
    ) -> Result<Option<(ProviderKind, String, Vec<ConversationContentLine>)>> {
        let conversation = self.connection.query_row(
            "SELECT c.provider, c.conversation_id
                 FROM conversations c
                 LEFT JOIN conversation_states cs
                    ON cs.provider = c.provider AND cs.conversation_id = c.conversation_id
                 WHERE (c.resume_hash = ?1 OR c.conversation_id = ?1) AND cs.forgotten_at IS NULL",
            params![resume_hash],
            |row| {
                let provider_slug: String = row.get(0)?;
                let provider = ProviderKind::from_slug(&provider_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error))
                })?;
                Ok((provider, row.get::<_, String>(1)?))
            },
        );

        let (provider, conversation_id) = match conversation {
            Ok(value) => value,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(error) => return Err(error).context("failed to load conversation for resume hash"),
        };

        let mut statement = self
            .connection
            .prepare(
                "SELECT message_id, role, content
                 FROM messages
                 WHERE provider = ?1 AND conversation_id = ?2
                 ORDER BY id ASC",
            )
            .context("failed to prepare resume query")?;

        let rows = statement
            .query_map(params![provider.as_slug(), &conversation_id], |row| {
                let role_slug: String = row.get(1)?;
                let role = parse_message_role(&role_slug).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(1, Type::Text, Box::new(error))
                })?;
                Ok(ConversationContentLine {
                    message_id: row.get(0)?,
                    role,
                    content: row.get(2)?,
                })
            })
            .context("failed to query resumed messages")?;

        let mut messages = Vec::new();
        for row in rows {
            messages.push(row?);
        }

        Ok(Some((provider, conversation_id, messages)))
    }
}

fn render_message_rows(
    provider: &ProviderKind,
    conversation_id: &str,
    messages: &[ConversationContentLine],
    indices: &[usize],
) -> Vec<MessageRow> {
    indices
        .iter()
        .map(|index| MessageRow {
            provider: *provider,
            conversation_id: conversation_id.to_owned(),
            message_id: messages[*index].message_id.clone(),
            role: messages[*index].role,
            content: messages[*index].content.clone(),
        })
        .collect()
}

fn parse_updated_at(value: String) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(&value)
        .map(|timestamp| timestamp.with_timezone(&Utc))
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(4, Type::Text, Box::new(error)))
}

fn parse_optional_updated_at(value: Option<String>) -> rusqlite::Result<Option<DateTime<Utc>>> {
    value.map(parse_updated_at).transpose()
}

fn message_role_slug(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

fn render_extracted_conversation_bundle(messages: &[ConversationContentLine]) -> Option<String> {
    let selected = extract_resume_selection(messages).selected;
    if selected.is_empty() {
        return None;
    }

    Some(
        selected
            .into_iter()
            .filter(|index| !is_extraction_noise_message(&messages[*index]))
            .map(|index| {
                let message = &messages[index];
                format!("{}: {}", message_role_slug(message.role), message.content)
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

struct ResumeSelection {
    opening: Vec<usize>,
    signals: Vec<usize>,
    middle: Vec<usize>,
    latest: Vec<usize>,
    selected: Vec<usize>,
}

fn extract_resume_selection(messages: &[ConversationContentLine]) -> ResumeSelection {
    let mut opening = Vec::new();
    let mut latest = Vec::new();
    let mut signal_indices = BTreeSet::new();
    let mut selected = BTreeSet::new();

    if let Some(first_user) = messages.iter().position(is_resume_user_message) {
        opening.push(first_user);
        selected.insert(first_user);
        if let Some(first_reply) = messages
            .iter()
            .enumerate()
            .skip(first_user + 1)
            .find_map(|(index, message)| is_resume_assistant_message(message).then_some(index))
        {
            opening.push(first_reply);
            selected.insert(first_reply);
        }
    }

    if let Some(last_user) = messages.iter().rposition(is_resume_user_message) {
        let latest_end = messages
            .iter()
            .enumerate()
            .skip(last_user + 1)
            .filter_map(|(index, message)| {
                is_resume_assistant_message(message).then_some(index)
            })
            .last()
            .unwrap_or(last_user);
        for index in last_user..=latest_end {
            if !is_extraction_noise_message(&messages[index]) {
                latest.push(index);
                selected.insert(index);
            }
        }
    }

    for (index, message) in messages.iter().enumerate() {
        if is_signal_message(message) {
            signal_indices.insert(index);
            selected.insert(index);
        }
    }

    let opening_set = opening.iter().copied().collect::<BTreeSet<_>>();
    let latest_set = latest.iter().copied().collect::<BTreeSet<_>>();
    let signals = signal_indices
        .into_iter()
        .filter(|index| !opening_set.contains(index) && !latest_set.contains(index))
        .collect::<Vec<_>>();
    let signals_set = signals.iter().copied().collect::<BTreeSet<_>>();
    let middle = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| {
            (!is_extraction_noise_message(message)
                && !opening_set.contains(&index)
                && !latest_set.contains(&index)
                && !signals_set.contains(&index))
            .then_some(index)
        })
        .collect::<Vec<_>>();

    ResumeSelection {
        opening,
        signals,
        middle,
        latest,
        selected: selected.into_iter().collect(),
    }
}

fn is_resume_user_message(message: &ConversationContentLine) -> bool {
    message.role == MessageRole::User && !is_extraction_noise_message(message)
}

fn is_resume_assistant_message(message: &ConversationContentLine) -> bool {
    message.role == MessageRole::Assistant && !is_extraction_noise_message(message)
}

fn is_signal_message(message: &ConversationContentLine) -> bool {
    if is_extraction_noise_message(message) {
        return false;
    }

    match message.role {
        MessageRole::Tool => true,
        MessageRole::System | MessageRole::User | MessageRole::Assistant => {
            is_signal_content(&message.content)
        }
    }
}

fn is_extraction_noise_message(message: &ConversationContentLine) -> bool {
    match message.role {
        MessageRole::Tool => is_noise_tool_content(&message.content),
        MessageRole::System | MessageRole::User => is_context_boilerplate(&message.content),
        MessageRole::Assistant => false,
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

fn is_signal_content(content: &str) -> bool {
    let normalized = content.trim_start().to_lowercase();
    normalized.starts_with("skill:")
        || normalized.starts_with("plan:")
        || normalized.starts_with("task:")
        || normalized.starts_with("summary (")
        || normalized.starts_with("summary:")
        || normalized.starts_with("# plan")
        || normalized.starts_with("# task")
        || normalized.contains("\n# plan")
        || normalized.contains("\n# task")
}

fn compact_search_bundle(bundle: &str) -> String {
    const MAX_LEN: usize = 500;

    let compact = bundle
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");

    if compact.len() <= MAX_LEN {
        compact
    } else {
        let end = compact
            .char_indices()
            .map(|(index, _)| index)
            .take_while(|index| *index <= MAX_LEN)
            .last()
            .unwrap_or(0);
        format!("{}...", &compact[..end])
    }
}

fn parse_message_role(role: &str) -> std::result::Result<MessageRole, io::Error> {
    match role {
        "system" => Ok(MessageRole::System),
        "user" => Ok(MessageRole::User),
        "assistant" => Ok(MessageRole::Assistant),
        "tool" => Ok(MessageRole::Tool),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown message role: {role}"),
        )),
    }
}

fn parse_embedding(value: &str) -> std::result::Result<Vec<f32>, io::Error> {
    let parsed: Value = serde_json::from_str(value).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid embedding json: {error}"),
        )
    })?;
    let values = parsed.as_array().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "embedding json must be an array of floats",
        )
    })?;

    values
        .iter()
        .map(|item| {
            item.as_f64().map(|value| value as f32).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "embedding json contains a non-numeric value",
                )
            })
        })
        .collect()
}
