//! Session persistence implementations: in-memory (tests) and append-only JSONL on disk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use harness_protocol::{EventEnvelope, ProtocolError, ProtocolResult, SessionId, SessionInfo};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;

use crate::traits::SessionStore;

// ---------------------------------------------------------------------------
// In-Memory Session Store (tests & ephemeral runs)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct MemorySessionStore {
    sessions: RwLock<HashMap<SessionId, SessionInfo>>,
    events: RwLock<HashMap<SessionId, Vec<EventEnvelope>>>,
}

impl MemorySessionStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SessionStore for MemorySessionStore {
    async fn create_session(&self, info: SessionInfo) -> ProtocolResult<()> {
        let id = info.id.clone();
        self.sessions.write().await.insert(id.clone(), info);
        self.events.write().await.entry(id).or_default();
        Ok(())
    }

    async fn update_session(&self, info: SessionInfo) -> ProtocolResult<()> {
        let mut sessions = self.sessions.write().await;
        if !sessions.contains_key(&info.id) {
            return Err(ProtocolError::SessionNotFound(info.id));
        }
        sessions.insert(info.id.clone(), info);
        Ok(())
    }

    async fn get_session(&self, session_id: &SessionId) -> ProtocolResult<Option<SessionInfo>> {
        Ok(self.sessions.read().await.get(session_id).cloned())
    }

    async fn list_sessions(&self) -> ProtocolResult<Vec<SessionInfo>> {
        let mut list: Vec<SessionInfo> = self.sessions.read().await.values().cloned().collect();
        list.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        Ok(list)
    }

    async fn append_event(&self, envelope: &EventEnvelope) -> ProtocolResult<()> {
        self.events
            .write()
            .await
            .entry(envelope.session_id.clone())
            .or_default()
            .push(envelope.clone());
        Ok(())
    }

    async fn load_events(
        &self,
        session_id: &SessionId,
        after_seq: Option<u64>,
    ) -> ProtocolResult<Vec<EventEnvelope>> {
        let min_seq = after_seq.unwrap_or(0);
        let map = self.events.read().await;
        let events = map
            .get(session_id)
            .map(|v| v.iter().filter(|e| e.seq > min_seq).cloned().collect())
            .unwrap_or_default();
        Ok(events)
    }
}

// ---------------------------------------------------------------------------
// Append-Only JSONL Session Store
// ---------------------------------------------------------------------------

/// Stores each session inside `<root>/<session_id>/` as:
/// - `meta.json` — current [`SessionInfo`] snapshot
/// - `events.jsonl` — append-only newline-delimited [`EventEnvelope`] log
#[derive(Debug, Clone)]
pub struct JsonlSessionStore {
    root: PathBuf,
}

impl JsonlSessionStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn session_dir(&self, session_id: &str) -> PathBuf {
        self.root.join(session_id)
    }

    fn meta_path(&self, session_id: &str) -> PathBuf {
        self.session_dir(session_id).join("meta.json")
    }

    fn events_path(&self, session_id: &str) -> PathBuf {
        self.session_dir(session_id).join("events.jsonl")
    }

    async fn write_meta(&self, path: &Path, info: &SessionInfo) -> ProtocolResult<()> {
        let bytes =
            serde_json::to_vec_pretty(info).map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, bytes)
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        fs::rename(&tmp, path)
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        Ok(())
    }
}

#[async_trait]
impl SessionStore for JsonlSessionStore {
    async fn create_session(&self, info: SessionInfo) -> ProtocolResult<()> {
        let dir = self.session_dir(&info.id);
        fs::create_dir_all(&dir)
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        self.write_meta(&self.meta_path(&info.id), &info).await
    }

    async fn update_session(&self, info: SessionInfo) -> ProtocolResult<()> {
        let path = self.meta_path(&info.id);
        if !path.exists() {
            return Err(ProtocolError::SessionNotFound(info.id));
        }
        self.write_meta(&path, &info).await
    }

    async fn get_session(&self, session_id: &SessionId) -> ProtocolResult<Option<SessionInfo>> {
        let path = self.meta_path(session_id);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&path)
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let info: SessionInfo =
            serde_json::from_slice(&bytes).map_err(|e| ProtocolError::Storage(e.to_string()))?;
        Ok(Some(info))
    }

    async fn list_sessions(&self) -> ProtocolResult<Vec<SessionInfo>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut entries = fs::read_dir(&self.root)
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let mut sessions = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?
        {
            let meta = entry.path().join("meta.json");
            if meta.is_file() {
                if let Ok(bytes) = fs::read(&meta).await {
                    if let Ok(info) = serde_json::from_slice::<SessionInfo>(&bytes) {
                        sessions.push(info);
                    }
                }
            }
        }
        sessions.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        Ok(sessions)
    }

    async fn append_event(&self, envelope: &EventEnvelope) -> ProtocolResult<()> {
        let dir = self.session_dir(&envelope.session_id);
        fs::create_dir_all(&dir)
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;

        let mut line =
            serde_json::to_string(envelope).map_err(|e| ProtocolError::Storage(e.to_string()))?;
        line.push('\n');

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.events_path(&envelope.session_id))
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        file.write_all(line.as_bytes())
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        file.flush()
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        Ok(())
    }

    async fn load_events(
        &self,
        session_id: &SessionId,
        after_seq: Option<u64>,
    ) -> ProtocolResult<Vec<EventEnvelope>> {
        let path = self.events_path(session_id);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&path)
            .await
            .map_err(|e| ProtocolError::Storage(e.to_string()))?;
        let min_seq = after_seq.unwrap_or(0);
        let mut events = Vec::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let env: EventEnvelope = serde_json::from_str(trimmed)
                .map_err(|e| ProtocolError::Storage(e.to_string()))?;
            if env.seq > min_seq {
                events.push(env);
            }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harness_protocol::{HarnessEvent, PermissionMode};
    use tempfile::tempdir;

    #[tokio::test]
    async fn jsonl_store_persists_and_replays_after_seq() {
        let dir = tempdir().unwrap();
        let store = JsonlSessionStore::new(dir.path());
        let info = SessionInfo {
            id: "sess-jsonl".into(),
            cwd: PathBuf::from("/tmp"),
            model: "test-model".into(),
            mode: PermissionMode::Ask,
            created_at_ms: 100,
            updated_at_ms: 100,
            last_seq: 0,
        };
        store.create_session(info.clone()).await.unwrap();

        for seq in 1..=3 {
            let env = EventEnvelope {
                seq,
                timestamp_ms: 100 + seq,
                session_id: info.id.clone(),
                event: HarnessEvent::TextDelta {
                    turn_id: "t1".into(),
                    delta: format!("chunk-{seq}"),
                },
            };
            store.append_event(&env).await.unwrap();
        }

        let all = store.load_events(&info.id, None).await.unwrap();
        assert_eq!(all.len(), 3);

        let tail = store.load_events(&info.id, Some(1)).await.unwrap();
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].seq, 2);
        assert_eq!(tail[1].seq, 3);

        let listed = store.list_sessions().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "sess-jsonl");
    }
}
