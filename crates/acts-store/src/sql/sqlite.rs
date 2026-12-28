//! SQLite backend over the shared SeaORM storage implementation.

use super::{SqlStore, sqlite_url};
use crate::error::Result;
use crate::query::{Filter, Query};
use crate::storage::{
    CollectionSchema, DocumentGuard, DocumentMutation, DocumentStore, DocumentWrite, PageData,
    Storage, StorageUsage, StoreView, WriteGuard,
};
use async_trait::async_trait;
use serde_json::Value as JsonValue;
use std::sync::Arc;

#[derive(Clone)]
pub struct SqliteStore {
    inner: Arc<SqlStore>,
}

impl SqliteStore {
    pub async fn open(path: &str) -> Result<Self> {
        let (url, memory) = sqlite_url(path);
        let max_connections = if memory { 1 } else { 4 };
        Ok(Self {
            inner: Arc::new(SqlStore::open(&url, max_connections).await?),
        })
    }

    pub async fn open_in_memory() -> Result<Self> {
        Self::open(":memory:").await
    }
}

#[async_trait]
impl Storage for SqliteStore {
    fn documents(&self) -> Arc<dyn DocumentStore> {
        self.inner.documents()
    }

    async fn fetch(
        &self,
        schema: &CollectionSchema,
        id: &str,
    ) -> Result<Option<(JsonValue, Vec<u8>)>> {
        self.inner.fetch(schema, id).await
    }

    async fn query(&self, schema: &CollectionSchema, query: &Query) -> Result<PageData<JsonValue>> {
        self.inner.query(schema, query).await
    }

    async fn query_all(&self, schema: &CollectionSchema, query: &Query) -> Result<Vec<JsonValue>> {
        self.inner.query_all(schema, query).await
    }

    async fn matching_ids(
        &self,
        schema: &CollectionSchema,
        filter: Option<&Filter>,
    ) -> Result<Vec<String>> {
        self.inner.matching_ids(schema, filter).await
    }

    async fn find_matching(
        &self,
        schema: &CollectionSchema,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
    ) -> Result<Option<JsonValue>> {
        self.inner.find_matching(schema, query, pred).await
    }

    async fn apply(
        &self,
        writes: &[DocumentWrite],
        guards: &[WriteGuard],
        doc_guards: &[DocumentGuard],
    ) -> Result<bool> {
        self.inner.apply(writes, guards, doc_guards).await
    }

    async fn rebuild_index(&self, schema: &CollectionSchema) -> Result<usize> {
        self.inner.rebuild_index(schema).await
    }

    async fn usage(&self) -> Result<Option<StorageUsage>> {
        self.inner.usage().await
    }

    async fn flush(&self) -> Result<()> {
        self.inner.flush().await
    }

    fn saturated(&self) -> bool {
        self.inner.saturated()
    }
}

#[async_trait]
impl DocumentStore for SqliteStore {
    async fn read_many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.inner.read_many(keys).await
    }

    async fn scan_prefix(&self, prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
        self.inner.scan_prefix(prefix).await
    }

    async fn scan_range(
        &self,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        self.inner.scan_range(prefix, lower, upper).await
    }

    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.inner.read_stable(keys).await
    }

    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<StoreView> {
        self.inner.read_view(keys, prefix).await
    }

    async fn atomic_batch(
        &self,
        guards: &[DocumentGuard],
        mutations: &[DocumentMutation],
    ) -> Result<bool> {
        self.inner.atomic_batch(guards, mutations).await
    }
}
