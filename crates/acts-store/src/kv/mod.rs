//! The low-level key/value contract used by KV backends and the schema-to-KV
//! conversion. Kernel code never names this trait; it is the KV backend's own
//! storage primitive.

use crate::error::{Result, StoreError};
use crate::query::{Filter, Query};
use crate::storage::{
    CollectionSchema, DocumentGuard, DocumentMutation, DocumentStore, DocumentWrite, PageData,
    STABLE_READ_ATTEMPTS, Storage, StorageUsage, StoreView, WriteGuard,
};
use async_trait::async_trait;
use serde_json::Value as JsonValue;
use std::sync::Arc;

pub mod collection;
pub mod memory;
pub mod pressure;
#[cfg(feature = "rocksdb")]
pub mod rocksdb;
pub mod shard;
#[cfg(feature = "sled")]
pub mod sled;

pub use collection::KvCollection;
pub use memory::KvMemoryStore;
#[cfg(feature = "rocksdb")]
pub use rocksdb::{
    DEFAULT_MAX_IN_FLIGHT_WRITES, DEFAULT_WRITE_BUFFER_BYTES, RocksdbOptions, RocksdbStore,
};
pub use shard::{
    DEFAULT_SHARD_WRITES, DEFAULT_VIRTUAL_NODES, RebalanceReport, Shard, ShardConfig, ShardRole,
    ShardedStore,
};
#[cfg(feature = "sled")]
pub use sled::{DEFAULT_FLUSH_EVERY_MS, SledStore};

/// The key separator between the collection prefix, field/value segments and
/// row id in the KV conversion.
pub(crate) const KEY_SEP: &str = "-";
/// The byte immediately after `KEY_SEP` (`-` = 0x2D -> `.` = 0x2E), used to
/// address the end of a value group in key-range scans.
pub(crate) const KEY_SEP_SUCC: &str = ".";

pub struct ScanOptions {
    /// list is in reverse order
    pub is_rev: bool,
    /// scan operation
    pub op: ScanOperation,
    /// The prefix that bounds the scan. All returned keys must start with this prefix.
    /// For point ops (Eq/Ne/In) this is the field-level prefix
    /// (e.g., "tasks-state-"), and `key` is the full value prefix passed to
    /// [`KvStore::scan_prefix`].
    /// For [`ScanOperation::Range`] the prefix is the same field-level prefix;
    /// the interval bounds are full keys and already contain the prefix.
    pub prefix: String,
}

impl ScanOptions {
    pub fn new(op: ScanOperation, prefix: String, is_rev: bool) -> Self {
        Self { is_rev, op, prefix }
    }
}

pub enum ScanOperation {
    /// Not equal — keys that start with the parent prefix but NOT with `key`
    Ne,

    /// Equal — keys that start with `key` (a full value-key prefix)
    Eq,

    /// Key starts with any one of the given full value-key prefixes (e.g.,
    /// "tasks-state-Completed-").
    In { values: Vec<String> },

    /// Half-open interval over full keys inside the scan prefix: every
    /// returned key satisfies `lower <= key` (when `lower` is `Some`) and
    /// `key < upper` (when `upper` is `Some`).
    ///
    /// Bounds are computed by the collection layer, never by backends:
    /// inclusive value-range ends are encoded with the sentinel
    /// `KEY_SEP_SUCC`, so a bound `..<v>-` group is
    /// addressed as `upper = ..<v>+SUCC` (covers every `..<v>-<id>` key and
    /// nothing above it). Backends only compare full key strings.
    Range {
        lower: Option<String>,
        upper: Option<String>,
    },
}

/// One mutation of an atomic [`KvStore::batch`] write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreBatchOp {
    /// Store (overwrite) `value` under `key`.
    Put { key: String, value: Vec<u8> },
    /// Remove `key`.
    Delete { key: String },
}

/// The state a [`KvStore::batch`] requires `key` to hold *at the moment its ops
/// commit* — the read a read-modify-write decided on, moved inside the write's
/// atomic unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreGuard {
    /// The key whose stored bytes gate the batch.
    pub key: String,
    /// The exact bytes `key` MUST hold for the batch to apply; `None` requires
    /// the key to be absent.
    pub expected: Option<Vec<u8>>,
}

impl StoreGuard {
    /// Require `key` to still hold `expected`.
    pub fn holds(key: impl Into<String>, expected: impl Into<Vec<u8>>) -> Self {
        Self {
            key: key.into(),
            expected: Some(expected.into()),
        }
    }

    /// Require `key` to still be absent.
    pub fn absent(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            expected: None,
        }
    }

    /// Whether `stored` satisfies this guard.
    pub fn matches(&self, stored: Option<&[u8]>) -> bool {
        match (&self.expected, stored) {
            (None, None) => true,
            (Some(expected), Some(stored)) => expected.as_slice() == stored,
            _ => false,
        }
    }
}

/// One stable view of a key set and a key-prefix range, as
/// [`KvStore::read_view`] observed them.

#[async_trait::async_trait]
pub trait KvStore: Send + Sync {
    /// Read one key. Backends that support a native batch read should override
    /// [`KvStore::many`] for efficiency; the default loops over `one`.
    async fn one(&self, key: &str) -> Result<Option<Vec<u8>>>;

    /// The backend's identity and physical footprint, as `sys:status` reports
    /// it. `None` — the default — says the backend cannot (or will not)
    /// measure itself; a monitoring answer then shows the store as unknown
    /// instead of inventing a number.
    async fn usage(&self) -> Result<Option<StorageUsage>> {
        Ok(None)
    }

    /// Force everything applied so far to stable storage.
    ///
    /// Transactional backends (Postgres) make every commit durable before it
    /// returns, so the default is a no-op. An embedded backend whose writes
    /// are applied to an in-memory log and made durable by a background
    /// flusher (sled) overrides this; the engine calls it at a graceful
    /// shutdown and an embedder may call it at any acknowledgement boundary
    /// it needs to make durable.
    async fn flush(&self) -> Result<()> {
        Ok(())
    }

    /// Whether the backend is currently applying as many writes as it admits
    /// and would make a new write wait.
    ///
    /// This is the database half of the engine's write backpressure. The
    /// store-writer shards already bound their own queues and latch saturated
    /// when a producer has to wait for room; a backend that bounds its own
    /// write pipeline (the RocksDB backend and the sharded wrapper do) answers
    /// `true` here while that pipeline is full, and
    /// [`Runtime::store_writer_saturated`](crate::Engine) reports the
    /// combination. Producers that already consult the engine's saturation can
    /// therefore stop before the database queue fills, instead of discovering
    /// the limit as a stalled writer. The default is `false`: a backend with
    /// no bounded write pipeline of its own has nothing to report.
    fn saturated(&self) -> bool {
        false
    }

    /// Read several keys in one logical call. The default preserves
    /// compatibility for stores without a native batch read; backends with a
    /// network or SQL round trip should override it.
    async fn many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        let mut values = Vec::with_capacity(keys.len());
        for key in keys {
            values.push(self.one(key).await?);
        }
        Ok(values)
    }

    /// Read `keys` as one committed version.
    ///
    /// Every value in the answer was stored at the same version: a write that
    /// lands while the read runs makes the method sample again instead of
    /// returning a mix of the versions on either side of it. The proof the
    /// default relies on is that a caller includes its version token (the
    /// document head) among `keys` and that token changes on every write, so
    /// two identical samples straddle no write at all.
    ///
    /// The default double-samples the keys; a backend that can read them
    /// inside one native transaction/snapshot (`MemoryStore`, `SledStore`,
    /// `SqliteStore`, `PostgresStore`, `RocksdbStore`; and `ShardedStore` when
    /// the whole family maps to one shard) overrides this and answers on the
    /// first sample. [`STABLE_READ_ATTEMPTS`] bounds the sampling: exhausting it is
    /// reported as an error, never as corruption — the caller retries later.
    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        for _ in 0..STABLE_READ_ATTEMPTS {
            let before = self.many(keys).await?;
            let after = self.many(keys).await?;
            if before == after {
                return Ok(before);
            }
            tokio::task::yield_now().await;
        }
        Err(StoreError::Store(format!(
            "store keys did not stay stable across {STABLE_READ_ATTEMPTS} samples; \
             a writer is committing without a pause"
        )))
    }

    /// Read `keys` **and** every entry under `prefix` as one committed version.
    ///
    /// This is the primitive a repository uses to reassemble a document family
    /// whose parts are written by one [`KvStore::batch`] (a head plus its base,
    /// log window and derived indexes): every part of the answer belongs to the
    /// same version, so a family that is consistent in storage cannot be
    /// observed half-updated and diagnosed as corrupt.
    ///
    /// The default samples `keys` around the prefix scan and repeats until both
    /// samples agree (the same version-token argument as
    /// [`KvStore::read_stable`]). Backends with a native snapshot override it;
    /// exhausting [`STABLE_READ_ATTEMPTS`] is an error, not a verdict.
    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<StoreView> {
        for _ in 0..STABLE_READ_ATTEMPTS {
            let before = self.read_stable(keys).await?;
            let entries = self
                .scan_prefix(
                    prefix,
                    ScanOptions::new(ScanOperation::Eq, prefix.to_owned(), false),
                )
                .await?;
            let after = self.read_stable(keys).await?;
            if before == after {
                let mut entries: Vec<(String, Vec<u8>)> = entries
                    .into_iter()
                    .filter(|(key, _)| key.starts_with(prefix))
                    .collect();
                entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
                return Ok(StoreView {
                    values: before,
                    entries,
                });
            }
            tokio::task::yield_now().await;
        }
        Err(StoreError::Store(format!(
            "store view did not reach one stable version across \
             {STABLE_READ_ATTEMPTS} samples; a writer is committing without a pause"
        )))
    }

    /// Write one key.
    async fn put(&self, key: &str, value: Vec<u8>) -> Result<()>;

    /// Delete one key.
    async fn delete(&self, key: &str) -> Result<()>;

    /// Apply `ops` as one unit, and only while every guard still holds.
    ///
    /// One call, one atomic step of the backend:
    ///
    /// - with no guards, all of `ops` become visible together, or — on a
    ///   backend that commits atomically — none of them does. The collection
    ///   layer uses this for `create`/`update`/`delete`, so a document row and
    ///   its index entries are written together instead of as a sequence of
    ///   independently committed keys a mid-write failure could tear.
    /// - with guards, the guard reads join that same unit: `Ok(false)` says a
    ///   guard did not hold **and no op was applied**, which is the caller's
    ///   signal to re-read and decide again, never a partial write. This is
    ///   what makes a read-modify-write safe against another writer — the
    ///   read the write was computed from is re-checked at commit time, not
    ///   before it — and it is the primitive [`crate::DbLease`] builds an
    ///   exclusive database lease on.
    ///
    /// A backend that cannot put the guard reads in the same atomic unit as
    /// the writes MUST report an error rather than commit a check-then-write:
    /// the default below does exactly that, so a custom [`KvStore`] inherits a
    /// safe refusal instead of a silent race. `MemoryStore` (in `acts`) and
    /// the `acts-store` backends `SledStore`, `SqliteStore`,
    /// `PostgresStore` and `RocksdbStore` commit through a native transaction
    /// with the guards included (a guardless single-op batch falls back to `put`/`delete`,
    /// skipping transaction overhead).
    ///
    /// A guard set rather than one optional guard, because a decorator has to
    /// be able to add its own condition to the caller's: [`crate::FencedStore`]
    /// commits the lease row *and* whatever guard the caller passed, in one
    /// batch. Every caller in this workspace passes `&[]` or a one-element
    /// slice — a read-modify-write over several documents (a model and its
    /// trigger rows, a process and all of its rows) is what the shape is for
    /// beyond that.
    async fn batch(&self, ops: &[StoreBatchOp], guards: &[StoreGuard]) -> Result<bool> {
        if guards.is_empty() {
            for op in ops {
                match op {
                    StoreBatchOp::Put { key, value } => self.put(key, value.clone()).await?,
                    StoreBatchOp::Delete { key } => self.delete(key).await?,
                }
            }
            return Ok(true);
        }
        let _ = ops;
        Err(StoreError::Store(
            "this store cannot commit a guarded batch: it cannot make a read \
             and the writes it decided on one atomic unit, so an exclusive \
             database lease cannot be provided on it"
                .to_string(),
        ))
    }

    /// Return every entry whose key starts with `key` and matches `options`.
    ///
    /// Entry order is unspecified: a backend may iterate an ordered key space
    /// (SQLite/Postgres `ORDER BY key`, an in-memory `BTreeMap`). Callers that
    /// need an order MUST impose it themselves.
    async fn scan_prefix(&self, key: &str, options: ScanOptions) -> Result<Vec<(String, Vec<u8>)>>;
}

/// The schema-to-KV adapter: converts each collection's schema to KV data and
/// index keys over a `KvStore`.
#[derive(Clone)]
pub struct KvStorage {
    kv: Arc<dyn KvStore>,
    docs: KvDocumentStore,
}

impl KvStorage {
    pub fn new(kv: Arc<dyn KvStore>) -> Self {
        let docs = KvDocumentStore::new(kv.clone());
        Self { kv, docs }
    }

    pub fn kv(&self) -> Arc<dyn KvStore> {
        self.kv.clone()
    }

    fn collection(&self, schema: &CollectionSchema) -> KvCollection<collection::SchemaMarker> {
        KvCollection::from_schema(schema.clone(), self.kv.clone())
    }
}

#[async_trait]
impl Storage for KvStorage {
    fn documents(&self) -> Arc<dyn DocumentStore> {
        Arc::new(self.docs.clone())
    }

    async fn fetch(
        &self,
        schema: &CollectionSchema,
        id: &str,
    ) -> Result<Option<(JsonValue, Vec<u8>)>> {
        self.collection(schema).fetch_json(id).await
    }

    async fn query(&self, schema: &CollectionSchema, query: &Query) -> Result<PageData<JsonValue>> {
        self.collection(schema).query_json(query).await
    }

    async fn query_all(&self, schema: &CollectionSchema, query: &Query) -> Result<Vec<JsonValue>> {
        self.collection(schema).query_all_json(query).await
    }

    async fn matching_ids(
        &self,
        schema: &CollectionSchema,
        filter: Option<&Filter>,
    ) -> Result<Vec<String>> {
        self.collection(schema).matching_ids_json(filter).await
    }

    async fn find_matching(
        &self,
        schema: &CollectionSchema,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
    ) -> Result<Option<JsonValue>> {
        self.collection(schema)
            .find_matching_json(query, pred)
            .await
    }

    async fn apply(
        &self,
        writes: &[DocumentWrite],
        guards: &[WriteGuard],
        doc_guards: &[DocumentGuard],
    ) -> Result<bool> {
        let mut ops = Vec::new();
        let mut kv_guards = Vec::with_capacity(guards.len() + doc_guards.len());
        for guard in guards {
            let collection = self.collection(&guard.schema);
            kv_guards.push(StoreGuard {
                key: collection.data_key_for(&guard.id),
                expected: guard.expected.clone(),
            });
        }
        for guard in doc_guards {
            kv_guards.push(StoreGuard {
                key: guard.key.clone(),
                expected: guard.expected.clone(),
            });
        }
        for write in writes {
            let collection = self.collection(&write.schema);
            ops.extend(
                collection
                    .write_ops(&write.id, write.value.as_ref())
                    .await?,
            );
        }
        if ops.is_empty() && kv_guards.is_empty() {
            return Ok(true);
        }
        self.kv.batch(&ops, &kv_guards).await
    }

    async fn rebuild_index(&self, schema: &CollectionSchema) -> Result<usize> {
        self.collection(schema).rebuild_index().await
    }

    async fn usage(&self) -> Result<Option<StorageUsage>> {
        self.kv.usage().await
    }

    async fn flush(&self) -> Result<()> {
        self.kv.flush().await
    }

    fn saturated(&self) -> bool {
        self.kv.saturated()
    }
}

#[async_trait]
impl DocumentStore for KvStorage {
    async fn read_many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.docs.read_many(keys).await
    }

    async fn scan_prefix(&self, prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
        self.docs.scan_prefix(prefix).await
    }

    async fn scan_range(
        &self,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        self.docs.scan_range(prefix, lower, upper).await
    }

    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.docs.read_stable(keys).await
    }

    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<StoreView> {
        self.docs.read_view(keys, prefix).await
    }

    async fn atomic_batch(
        &self,
        guards: &[DocumentGuard],
        mutations: &[DocumentMutation],
    ) -> Result<bool> {
        self.docs.atomic_batch(guards, mutations).await
    }
}

/// Zero-blocking adapter from the kernel's document port to a `KvStore`.
#[derive(Clone)]
pub struct KvDocumentStore {
    inner: Arc<dyn KvStore>,
}

impl KvDocumentStore {
    pub fn new(inner: Arc<dyn KvStore>) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl DocumentStore for KvDocumentStore {
    async fn read_many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.inner.many(keys).await
    }

    async fn scan_prefix(&self, prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
        let mut entries = self
            .inner
            .scan_prefix(
                prefix,
                ScanOptions::new(ScanOperation::Eq, prefix.to_owned(), false),
            )
            .await?;
        entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        Ok(entries)
    }

    async fn scan_range(
        &self,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let mut entries = self
            .inner
            .scan_prefix(
                prefix,
                ScanOptions::new(
                    ScanOperation::Range {
                        lower: lower.map(str::to_owned),
                        upper: upper.map(str::to_owned),
                    },
                    prefix.to_owned(),
                    false,
                ),
            )
            .await?;
        entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        Ok(entries)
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
        let guards = guards
            .iter()
            .map(|guard| StoreGuard {
                key: guard.key.clone(),
                expected: guard.expected.clone(),
            })
            .collect::<Vec<_>>();
        let mutations = mutations
            .iter()
            .map(|mutation| match mutation {
                DocumentMutation::Put { key, value } => StoreBatchOp::Put {
                    key: key.clone(),
                    value: value.clone(),
                },
                DocumentMutation::Delete { key } => StoreBatchOp::Delete { key: key.clone() },
            })
            .collect::<Vec<_>>();
        self.inner.batch(&mutations, &guards).await
    }
}
