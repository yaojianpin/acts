mod collection;
pub mod data;
#[cfg(feature = "delivery")]
mod delivery_rows;
mod lease;
mod memory;
pub mod query;

#[allow(clippy::module_inception)]
mod store;
pub(crate) mod writebehind;

use data::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value as JsonValue;
#[allow(unused_imports)]
pub use store::Store;

use crate::{ActError, Result};
use query::*;
use std::error::Error;
use strum::{AsRefStr, EnumIter};

#[allow(unused_imports)]
pub use memory::MemoryStore;

pub use lease::{
    DEFAULT_LEASE_RENEW, DEFAULT_LEASE_TTL, DbLease, FencedStore, LEASE_KEY, LeaseKeeper,
    LeaseRecord,
};

fn map_db_err(err: impl Error) -> ActError {
    ActError::Store(err.to_string())
}

#[derive(Debug, Clone, AsRefStr, PartialEq, Hash, Eq, EnumIter)]
pub enum StoreIden {
    #[strum(serialize = "packages")]
    Packages,
    #[strum(serialize = "models")]
    Models,
    #[strum(serialize = "procs")]
    Procs,
    #[strum(serialize = "tasks")]
    Tasks,
    #[strum(serialize = "vars")]
    Vars,
    #[strum(serialize = "messages")]
    Messages,
    #[strum(serialize = "deliveries")]
    Deliveries,
    #[strum(serialize = "channels")]
    Channels,
    #[strum(serialize = "events")]
    Events,
    #[strum(serialize = "ui_datas")]
    UiData,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PageData<T> {
    pub count: usize,
    pub page_num: usize,
    pub page_count: usize,
    pub page_size: usize,
    pub rows: Vec<T>,
}

impl<T> PageData<T> {
    /// Rebuild the page with different rows, keeping its paging metadata.
    pub fn with_rows<U>(self, rows: Vec<U>) -> PageData<U> {
        let PageData {
            count,
            page_num,
            page_count,
            page_size,
            ..
        } = self;
        PageData {
            count,
            page_num,
            page_count,
            page_size,
            rows,
        }
    }

    /// Map every row, keeping the paging metadata. The read-model executors
    /// use this to turn stored rows into their API shapes without re-listing
    /// the metadata fields at every call site.
    pub fn map_rows<U>(self, mut f: impl FnMut(&T) -> U) -> PageData<U> {
        let PageData {
            count,
            page_num,
            page_count,
            page_size,
            rows,
        } = self;
        PageData {
            count,
            page_num,
            page_count,
            page_size,
            rows: rows.iter().map(&mut f).collect(),
        }
    }
}

pub trait DbCollectionIden {
    /// The collection's key prefix — the namespace its documents and index
    /// rows live under. It is a plain string so a crate outside this one can
    /// define a collection of its own (the ACL's users and sessions do): the
    /// store keeps no registry of names, so two collections must choose
    /// different prefixes to stay apart.
    fn iden() -> String;
    fn indexed_fields() -> &'static [&'static str] {
        &[]
    }

    /// Indexed fields whose index-key order is also the query `order_by`
    /// order. A field must only be listed when every stored value has the
    /// same JSON type and that type is encoded in order-preserving form
    /// (currently the fixed-width unsigned/positive integer encoding).
    fn ordered_index_fields() -> &'static [&'static str] {
        &[]
    }
    fn version() -> i32 {
        0
    }

    /// Default deserialization for the current version — can be called by
    /// overriding `upcast` impls when the version matches [`Self::version()`].
    fn upcast_current(mut value: JsonValue) -> Result<Self>
    where
        Self: DeserializeOwned,
    {
        // Ensure v field exists for backward compatibility with older records
        if let JsonValue::Object(ref mut map) = value {
            map.entry("v".to_string())
                .or_insert_with(|| JsonValue::Number(serde_json::Number::from(0)));
        }
        serde_json::from_value(value).map_err(map_db_err)
    }

    fn upcast(value: JsonValue) -> Result<Self>
    where
        Self: DeserializeOwned,
    {
        Self::upcast_current(value)
    }
}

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
    /// [`crate::utils::consts::KEY_SEP_SUCC`], so a bound `..<v>-` group is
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreView {
    /// The value of every requested key, in the order the keys were given.
    pub values: Vec<Option<Vec<u8>>>,
    /// Every stored entry whose key starts with the view's prefix, ordered by
    /// key.
    pub entries: Vec<(String, Vec<u8>)>,
}

/// How many samples [`KvStore::read_stable`] / [`KvStore::read_view`] take
/// before reporting that the store kept moving. This is a bound on obtaining
/// *evidence* of a stable version, never a corruption verdict: a backend whose
/// native view is a real snapshot (memory, sled, SQLite, Postgres) answers on
/// the first sample.
pub const STABLE_READ_ATTEMPTS: usize = 64;

/// A store backend's self-reported footprint (`KvStore::usage`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageUsage {
    /// The backend's own word for itself: `memory`, `sled`, `sqlite`,
    /// `postgres` — or whatever a custom store calls itself.
    pub kind: String,
    /// The data's size on the backend's medium, in bytes, best effort: a
    /// walk of the sled directory, the SQLite file's page count times its
    /// page size, the Postgres database's total size. `None` when this
    /// cannot be measured (an in-memory store, a backend that failed to
    /// size itself).
    pub used_bytes: Option<u64>,
}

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
        Err(ActError::Store(format!(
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
        Err(ActError::Store(format!(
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
        Err(ActError::Store(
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

/// A projection's already-read view of the stored row.
///
/// The projector reads a row once to derive timings and the terminal
/// transition, then writes it. Passing that read back to
/// [`crate::store::Store::write_projection`] lets the conditional write
/// compare against it and use its exact bytes as the batch guard instead of
/// re-reading the same row; the store re-reads by itself when the guard fails,
/// so a writer outside this process still wins the race exactly as before.
pub(crate) enum ProjectionHint<T> {
    /// The row was absent when the caller read it.
    Absent,
    /// The row's decoded value and its exact stored bytes.
    Existing(T, Vec<u8>),
}

/// Outcome of a conditional projection write
/// ([`crate::store::Store::write_projection`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ConditionalWrite {
    /// The incoming row's source revision was newer and the write committed.
    Applied,
    /// The stored row already holds exactly the incoming row; nothing was
    /// written.
    Unchanged,
    /// The stored row's source revision is at least as new (or the caller
    /// supplied no revision); the write was refused.
    Stale,
}

/// One collection of documents, each with an id and the index rows derived
/// from its indexed fields.
///
/// The three mutations are read-modify-writes of a document (they read the
/// stored row to compute which index rows to drop) and each applies its data
/// row and index rows as one atomic [`KvStore::batch`]. They are serialized
/// per document, so any combination of `create`/`update`/`delete` racing on
/// one id leaves the index rows describing the document that ends up stored —
/// never a query result the data row does not back.
///
/// That serialization is per document *and per process*: `batch` makes a
/// single write all-or-nothing, it does not make a read-then-batch pair atomic
/// against another writer. A database written by more than one process is
/// coordinated outside this layer — [`crate::DbLease`] takes an exclusive
/// lease on the database and commits every write through the fence
/// ([`KvStore::batch`] under a [`StoreGuard`]), so an instance that lost the
/// lease has its writes refused instead of interleaving with the holder's. See
/// the document-lock registry notes in the store's `collection` module.
///
/// [`DbCollection::query`] answers one page; recovery, cleanup and
/// reconciliation read whole match sets through
/// [`DbCollection::query_all`]/[`DbCollection::matching_ids`]/
/// [`DbCollection::delete_all`], which no page size can silently truncate.
#[async_trait::async_trait]
pub trait DbCollection: Send + Sync {
    type Item;
    async fn exists(&self, id: &str) -> Result<bool>;
    /// A missing row is `Ok(None)` instead of an error. Only the explicit
    /// not-found case is normalized — a backend failure is still an error,
    /// so callers can tell "no record" from "the store is unavailable"; a
    /// caller that must have the row maps the `None` onto its own
    /// `ActError::NotFound`.
    async fn find(&self, id: &str) -> Result<Option<Self::Item>>;
    /// One page of the matching documents — at most `query.limit` rows;
    /// `count` reports how many rows match in total.
    async fn query(&self, query: &Query) -> Result<PageData<Self::Item>>;
    /// Every row matching `query.filter`, in `query.order_by` order (id order
    /// when it is unset) — the exhaustive counterpart of
    /// [`DbCollection::query`], whose rows stop at `query.limit`.
    ///
    /// `query.limit` sizes one document read batch, never the result;
    /// `query.offset` is not applied (an exhaustive read has no page to skip
    /// to).
    async fn query_all(&self, query: &Query) -> Result<Vec<Self::Item>>;
    /// Every id matching `filter` (`None` = every id of the collection),
    /// ascending — a delete of the whole match set reads its ids through
    /// here, never through a limited [`DbCollection::query`].
    async fn matching_ids(&self, filter: Option<&Filter>) -> Result<Vec<String>>;
    /// Delete every row matching `filter` (`None` = every row of the
    /// collection). Each row commits on its own — its index rows and its data
    /// row as one batch — so a failure mid-way leaves the remaining rows to
    /// the next pass rather than a row without its indexes.
    async fn delete_all(&self, filter: Option<&Filter>) -> Result<()> {
        for id in self.matching_ids(filter).await? {
            self.delete(&id).await?;
        }
        Ok(())
    }
    /// The first row matching `query.filter` for which `pred` holds, reading
    /// row bodies in `query.limit`-sized batches and stopping at the first
    /// hit — an existence test over a match set that may exceed one page.
    ///
    /// [`DbCollection::query`] could miss the row beyond its page, and
    /// [`DbCollection::query_all`] would materialize every row of the set;
    /// `query.limit` bounds the rows read at once here, not the search.
    async fn find_matching(
        &self,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a Self::Item) -> bool + Sync),
    ) -> Result<Option<Self::Item>>;
    /// Write `data` under its id **only while the id holds no stored row** —
    /// an insert, never an overwrite. `Ok(false)` says the row already exists
    /// and nothing was written; callers that mean "write this state, whatever
    /// the current one" use [`DbCollection::upsert`].
    async fn create(&self, data: &Self::Item) -> Result<bool>;
    /// Write `data` as the document of its id, replacing any stored document
    /// together with the index rows it no longer matches.
    async fn upsert(&self, data: &Self::Item) -> Result<bool>;
    /// Remove the document and every index row of it.
    async fn delete(&self, id: &str) -> Result<bool>;
    /// Replace the stored row of `data`'s id — only while it still holds
    /// `expected` exactly (the row the caller read). `false` says the stored
    /// row moved: nothing was applied.
    async fn update_guarded(&self, data: &Self::Item, expected: &Self::Item) -> Result<bool>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
    struct Row {
        id: String,
        #[serde(default)]
        v: i32,
    }

    impl DbCollectionIden for Row {
        fn iden() -> String {
            "modrows".to_string()
        }
    }

    #[test]
    fn map_db_err_wraps_the_message() {
        let err = serde_json::from_str::<i32>("nope").unwrap_err();
        let mapped = map_db_err(err);
        match mapped {
            ActError::Store(message) => assert!(message.contains("expected")),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    fn row_store() -> Store {
        Store::new(std::sync::Arc::new(MemoryStore::new()))
    }

    fn row(id: &str, v: i32) -> Row {
        Row {
            id: id.to_string(),
            v,
        }
    }

    #[tokio::test]
    async fn create_never_overwrites() {
        let store = row_store();
        let rows = store.collection::<Row>();

        assert!(rows.create(&row("a", 1)).await.unwrap());
        // the second insert is refused and the stored row is untouched
        assert!(!rows.create(&row("a", 2)).await.unwrap());
        assert_eq!(rows.find("a").await.unwrap().unwrap(), row("a", 1));
        // upsert is the write that does replace
        assert!(rows.upsert(&row("a", 2)).await.unwrap());
        assert_eq!(rows.find("a").await.unwrap().unwrap(), row("a", 2));
    }

    #[tokio::test]
    async fn update_guarded_refuses_a_stale_row() {
        let store = row_store();
        let rows = store.collection::<Row>();
        rows.create(&row("a", 1)).await.unwrap();

        // a write decided against the stored row lands
        assert!(
            rows.update_guarded(&row("a", 2), &row("a", 1))
                .await
                .unwrap()
        );
        assert_eq!(rows.find("a").await.unwrap().unwrap(), row("a", 2));
        // a write decided against the pre-update row is refused wholesale
        assert!(
            !rows
                .update_guarded(&row("a", 3), &row("a", 1))
                .await
                .unwrap()
        );
        assert_eq!(rows.find("a").await.unwrap().unwrap(), row("a", 2));
    }

    #[tokio::test]
    async fn upsert_rebuilds_the_index_rows() {
        let store = row_store();
        let rows = store.collection::<Row>();
        rows.create(&row("a", 1)).await.unwrap();
        rows.upsert(&row("a", 2)).await.unwrap();
        // the replaced document's index row is gone and the new one answers
        let q = Query {
            offset: 0,
            limit: 10,
            filter: Some(Filter {
                r#type: FilterType::And,
                exprs: vec![FilterExpr::Expr(Expr::eq("v", 2))],
            }),
            order_by: Vec::new(),
        };
        let page = rows.query(&q).await.unwrap();
        assert_eq!(page.rows, vec![row("a", 2)]);
    }

    #[test]
    fn page_data_with_rows_and_map_rows_keep_metadata() {
        let page = PageData {
            count: 7,
            page_num: 2,
            page_count: 4,
            page_size: 2,
            rows: vec![1i32, 2],
        };
        let replaced = page.with_rows(vec!["a", "b"]);
        assert_eq!(
            (
                replaced.count,
                replaced.page_num,
                replaced.page_count,
                replaced.page_size
            ),
            (7, 2, 4, 2)
        );
        assert_eq!(replaced.rows, vec!["a", "b"]);

        let page = PageData {
            count: 2,
            page_num: 1,
            page_count: 1,
            page_size: 10,
            rows: vec![1i32, 2],
        };
        let mapped = page.map_rows(|row| row * 10);
        assert_eq!(mapped.rows, vec![10, 20]);
        assert_eq!((mapped.count, mapped.page_size), (2, 10));
    }

    #[test]
    fn db_collection_iden_defaults_and_upcast() {
        assert_eq!(Row::version(), 0);
        assert!(Row::indexed_fields().is_empty());
        assert!(Row::ordered_index_fields().is_empty());
        assert_eq!(Row::iden(), "modrows");

        // The default upcast backfills a missing `v` with 0.
        let row = Row::upcast(json!({"id": "r1"})).unwrap();
        assert_eq!(
            row,
            Row {
                id: "r1".into(),
                v: 0
            }
        );

        // An existing v is preserved, and a body that cannot decode fails.
        let row = Row::upcast(json!({"id": "r2", "v": 3})).unwrap();
        assert_eq!(row.v, 3);
        assert!(Row::upcast(json!(42)).is_err());
    }
}
