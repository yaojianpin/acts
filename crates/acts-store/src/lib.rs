//! Storage contracts and backends for the acts workflow engine.
//!
//! The kernel (`acts`) owns workflow execution and defines its storage needs
//! through the ports in [`storage`]: aggregate document access (`DocumentStore`)
//! and collection documents (`Storage`). This crate owns every implementation:
//!
//! - [`MemoryStore`] — the non-KV in-memory backend: documents live directly in
//!   maps, with no key schema conversion and no index rows.
//! - [`kv::KvStorage`] — the schema-to-KV converter over [`kv::KvStore`]
//!   backends (`sled`, `rocksdb`, sharded).
//! - SQL backends (features `sqlite`/`postgres`) — the SeaORM implementation.
//! - [`lease`] — the exclusive database lease and the fenced storage view.

pub mod error;
pub mod kv;
pub mod lease;
pub mod memory;
pub mod query;
#[cfg(any(feature = "sqlite", feature = "postgres"))]
pub mod sql;
pub mod storage;

pub use error::StoreError;
#[cfg(feature = "sled")]
pub use kv::{DEFAULT_FLUSH_EVERY_MS, SledStore};
#[cfg(feature = "rocksdb")]
pub use kv::{
    DEFAULT_MAX_IN_FLIGHT_WRITES, DEFAULT_WRITE_BUFFER_BYTES, RocksdbOptions, RocksdbStore,
};
pub use kv::{
    DEFAULT_SHARD_WRITES, DEFAULT_VIRTUAL_NODES, KvCollection, KvDocumentStore, KvMemoryStore,
    KvStorage, KvStore, RebalanceReport, ScanOperation, ScanOptions, Shard, ShardConfig, ShardRole,
    ShardedStore, StoreBatchOp, StoreGuard,
};
pub use lease::{
    DEFAULT_LEASE_RENEW, DEFAULT_LEASE_TTL, DbLease, FencedStore, LEASE_KEY, LeaseKeeper,
    LeaseRecord,
};
pub use memory::MemoryStore;
pub use query::{Expr, ExprOp, Filter, FilterExpr, FilterType, OrderBy, Query, Sort};
#[cfg(feature = "postgres")]
pub use sql::postgres::PostgresStore;
#[cfg(feature = "sqlite")]
pub use sql::sqlite::SqliteStore;
pub use storage::{
    CollectionSchema, ConditionalWrite, DbCollection, DbCollectionIden, DocLocks, DocumentGuard,
    DocumentMutation, DocumentStore, DocumentWrite, IntoDocumentStore, IntoStorage, PageData,
    ProjectionHint, Storage, StorageUsage, StoreIden, StoreView, TypedCollection, WriteGuard,
    lock_docs,
};

pub use error::Result;

/// Test-compatibility paths for the modules and unit tests that moved out of
/// `acts::store` into this crate.
#[allow(unused_imports)]
pub(crate) mod store {
    pub use crate::error::{Result, StoreError};
    pub use crate::kv::{
        KvCollection, KvMemoryStore as MemoryStore, KvStore, ScanOperation, ScanOptions,
        StoreBatchOp, StoreGuard,
    };
    pub use crate::query::*;
    pub use crate::storage::*;
}

#[cfg(test)]
mod snapshot_view_tests {
    use super::*;
    use crate::kv::ScanOperation;
    use std::sync::Arc;

    struct Recording {
        inner: MemoryStore,
        views: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Storage for Recording {
        fn documents(&self) -> Arc<dyn DocumentStore> {
            self.inner.documents()
        }
        async fn fetch(
            &self,
            schema: &CollectionSchema,
            id: &str,
        ) -> Result<Option<(serde_json::Value, Vec<u8>)>> {
            self.inner.fetch(schema, id).await
        }
        async fn query(
            &self,
            schema: &CollectionSchema,
            query: &Query,
        ) -> Result<PageData<serde_json::Value>> {
            self.inner.query(schema, query).await
        }
        async fn query_all(
            &self,
            schema: &CollectionSchema,
            query: &Query,
        ) -> Result<Vec<serde_json::Value>> {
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
            pred: &(dyn for<'a> Fn(&'a serde_json::Value) -> Result<bool> + Sync),
        ) -> Result<Option<serde_json::Value>> {
            self.inner.find_matching(schema, query, pred).await
        }
        async fn apply(
            &self,
            writes: &[DocumentWrite],
            guards: &[WriteGuard],
            doc_guards: &[DocumentGuard],
        ) -> Result<bool> {
            self.views.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.apply(writes, guards, doc_guards).await
        }
        async fn rebuild_index(&self, schema: &CollectionSchema) -> Result<usize> {
            self.inner.rebuild_index(schema).await
        }
    }

    #[tokio::test]
    async fn memory_store_round_trips_documents_and_collections() {
        let store = MemoryStore::new();
        let docs = store.documents();
        let guard = DocumentGuard::absent("k");
        let mutation = DocumentMutation::Put {
            key: "k".into(),
            value: b"v".to_vec(),
        };
        assert!(docs.atomic_batch(&[guard], &[mutation]).await.unwrap());
        assert_eq!(
            docs.read_many(&["k".into()]).await.unwrap(),
            vec![Some(b"v".to_vec())]
        );

        let schema = CollectionSchema::new("demo", &["state"], &[], 0);
        let write = DocumentWrite {
            schema: schema.clone(),
            id: "1".into(),
            value: Some(serde_json::json!({ "id": "1", "state": "ready" })),
        };
        assert!(store.apply(&[write], &[], &[]).await.unwrap());
        let fetched = store.fetch(&schema, "1").await.unwrap().unwrap();
        assert_eq!(fetched.0["state"], "ready");
        let page = store
            .query(
                &schema,
                &Query::new().filter(Filter::and().expr(Expr::eq("state", "ready"))),
            )
            .await
            .unwrap();
        assert_eq!(page.count, 1);
        let _ = ScanOperation::Eq;
        let _ = Recording {
            inner: store,
            views: Default::default(),
        };
    }
}
