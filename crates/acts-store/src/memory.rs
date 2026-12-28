//! Non-KV in-memory store.
//!
//! This backend keeps the workflow kernel's documents directly: aggregate
//! documents are raw byte values keyed by their kernel key, and collection
//! rows are JSON values in per-collection maps. It has no key/value schema
//! conversion, no index rows and no encode/decode key layout — queries run
//! over the collection's documents with the shared evaluator.

use crate::error::{Result, StoreError};
use crate::query::{Filter, Query};
use crate::storage::{
    DocumentGuard, DocumentMutation, DocumentStore, DocumentWrite, PageData, Storage, StorageUsage,
    WriteGuard, evaluate_find_matching, evaluate_matching_ids, evaluate_query, evaluate_query_all,
};
use async_trait::async_trait;
use parking_lot::RwLock;
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Default, Debug)]
struct State {
    /// Aggregate document family keyspace (kernel bytes).
    documents: BTreeMap<String, Vec<u8>>,
    /// Collection documents, keyed by collection prefix then row id.
    collections: HashMap<String, BTreeMap<String, JsonValue>>,
}

/// A process-local, non-KV in-memory store.
#[derive(Clone, Default, Debug)]
pub struct MemoryStore {
    state: Arc<RwLock<State>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// The token for a stored collection document: the exact JSON bytes a
    /// mutation wrote.
    fn doc_token(json: &JsonValue) -> Result<Vec<u8>> {
        serde_json::to_vec(json).map_err(|error| StoreError::Store(error.to_string()))
    }

    fn snapshot_collection(&self, prefix: &str) -> Vec<(String, JsonValue)> {
        let state = self.state.read();
        state
            .collections
            .get(prefix)
            .map(|rows| {
                rows.iter()
                    .map(|(id, doc)| (id.clone(), doc.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn guard_holds(state: &State, guard: &WriteGuard) -> Result<bool> {
        let stored = state
            .collections
            .get(&guard.schema.prefix)
            .and_then(|rows| rows.get(&guard.id));
        match (guard.expected.as_deref(), stored) {
            (None, None) => Ok(true),
            (Some(expected), Some(doc)) => Ok(expected == Self::doc_token(doc)?.as_slice()),
            _ => Ok(false),
        }
    }
}

#[async_trait]
impl DocumentStore for MemoryStore {
    async fn read_many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        let state = self.state.read();
        Ok(keys
            .iter()
            .map(|key| state.documents.get(key).cloned())
            .collect())
    }

    async fn scan_prefix(&self, prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
        let state = self.state.read();
        Ok(state
            .documents
            .range(prefix.to_string()..)
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    async fn scan_range(
        &self,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let state = self.state.read();
        let start = match lower {
            Some(lower) if lower > prefix => lower.to_string(),
            _ => prefix.to_string(),
        };
        let mut entries = Vec::new();
        for (key, value) in state.documents.range(start..) {
            if !key.starts_with(prefix) {
                break;
            }
            if let Some(upper) = upper
                && key.as_str() >= upper
            {
                break;
            }
            entries.push((key.clone(), value.clone()));
        }
        Ok(entries)
    }

    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        let state = self.state.read();
        Ok(keys
            .iter()
            .map(|key| state.documents.get(key).cloned())
            .collect())
    }

    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<crate::storage::StoreView> {
        let state = self.state.read();
        let values = keys
            .iter()
            .map(|key| state.documents.get(key).cloned())
            .collect();
        let entries = state
            .documents
            .range(prefix.to_string()..)
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Ok(crate::storage::StoreView { values, entries })
    }

    async fn atomic_batch(
        &self,
        guards: &[DocumentGuard],
        mutations: &[DocumentMutation],
    ) -> Result<bool> {
        let mut state = self.state.write();
        for guard in guards {
            let stored = state.documents.get(&guard.key).map(Vec::as_slice);
            if !guard.matches(stored) {
                return Ok(false);
            }
        }
        for mutation in mutations {
            match mutation {
                DocumentMutation::Put { key, value } => {
                    state.documents.insert(key.clone(), value.clone());
                }
                DocumentMutation::Delete { key } => {
                    state.documents.remove(key);
                }
            }
        }
        Ok(true)
    }
}

#[async_trait]
impl Storage for MemoryStore {
    fn documents(&self) -> Arc<dyn DocumentStore> {
        Arc::new(self.clone())
    }

    async fn fetch(
        &self,
        schema: &crate::storage::CollectionSchema,
        id: &str,
    ) -> Result<Option<(JsonValue, Vec<u8>)>> {
        let doc = {
            let state = self.state.read();
            state
                .collections
                .get(&schema.prefix)
                .and_then(|rows| rows.get(id))
                .cloned()
        };
        match doc {
            Some(doc) => Ok(Some((doc.clone(), Self::doc_token(&doc)?))),
            None => Ok(None),
        }
    }

    async fn query(
        &self,
        schema: &crate::storage::CollectionSchema,
        query: &Query,
    ) -> Result<PageData<JsonValue>> {
        let docs = self.snapshot_collection(&schema.prefix);
        evaluate_query(&docs, query)
    }

    async fn query_all(
        &self,
        schema: &crate::storage::CollectionSchema,
        query: &Query,
    ) -> Result<Vec<JsonValue>> {
        let docs = self.snapshot_collection(&schema.prefix);
        evaluate_query_all(&docs, query)
    }

    async fn matching_ids(
        &self,
        schema: &crate::storage::CollectionSchema,
        filter: Option<&Filter>,
    ) -> Result<Vec<String>> {
        let docs = self.snapshot_collection(&schema.prefix);
        evaluate_matching_ids(&docs, filter)
    }

    async fn find_matching(
        &self,
        schema: &crate::storage::CollectionSchema,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
    ) -> Result<Option<JsonValue>> {
        let docs = self.snapshot_collection(&schema.prefix);
        evaluate_find_matching(&docs, query, pred)
    }

    async fn apply(
        &self,
        writes: &[DocumentWrite],
        guards: &[WriteGuard],
        doc_guards: &[DocumentGuard],
    ) -> Result<bool> {
        let mut state = self.state.write();
        for guard in doc_guards {
            let stored = state.documents.get(&guard.key).map(Vec::as_slice);
            if !guard.matches(stored) {
                return Ok(false);
            }
        }
        for guard in guards {
            if !Self::guard_holds(&state, guard)? {
                return Ok(false);
            }
        }
        for write in writes {
            let rows = state
                .collections
                .entry(write.schema.prefix.clone())
                .or_default();
            match &write.value {
                Some(value) => {
                    rows.insert(write.id.clone(), value.clone());
                }
                None => {
                    rows.remove(&write.id);
                }
            }
        }
        Ok(true)
    }

    async fn rebuild_index(&self, schema: &crate::storage::CollectionSchema) -> Result<usize> {
        let state = self.state.read();
        Ok(state
            .collections
            .get(&schema.prefix)
            .map_or(0, BTreeMap::len))
    }

    async fn usage(&self) -> Result<Option<StorageUsage>> {
        let state = self.state.read();
        let docs_bytes: usize = state
            .documents
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum();
        let collections_bytes: usize = state
            .collections
            .values()
            .flat_map(|rows| rows.iter())
            .map(|(id, value)| id.len() + value.to_string().len())
            .sum();
        Ok(Some(StorageUsage {
            kind: "memory".to_string(),
            used_bytes: Some((docs_bytes + collections_bytes) as u64),
        }))
    }
}
