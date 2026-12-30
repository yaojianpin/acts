//! Kernel-facing storage contracts: document-collection access, aggregate
//! document access, and the typed `DbCollection` adapter built on top.
//!
//! The workflow kernel (`acts`) only sees these traits. Concrete backends live
//! in this crate: the non-KV in-memory store, the SeaORM SQL stores, and the
//! schema-to-KV adapter over `KvStore` backends.

use crate::error::{Result, StoreError};
use crate::query::{ExprOp, Filter, FilterExpr, FilterType, Query, cmp_order_docs};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::LazyLock;
use strum::{AsRefStr, EnumIter};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// One page of a collection query.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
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

    /// Map every row, keeping the paging metadata.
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

/// A stored collection's metadata (what used to be the generic `T` metadata
/// in the KV collection implementation).
#[derive(Clone, Debug)]
pub struct CollectionSchema {
    pub prefix: String,
    pub indexed_fields: &'static [&'static str],
    pub ordered_index_fields: &'static [&'static str],
    pub version: i32,
}

impl CollectionSchema {
    pub fn of<T: DbCollectionIden>() -> Self {
        Self {
            prefix: T::iden(),
            indexed_fields: T::indexed_fields(),
            ordered_index_fields: T::ordered_index_fields(),
            version: T::version(),
        }
    }

    pub fn new(
        prefix: impl Into<String>,
        indexed_fields: &'static [&'static str],
        ordered_index_fields: &'static [&'static str],
        version: i32,
    ) -> Self {
        Self {
            prefix: prefix.into(),
            indexed_fields,
            ordered_index_fields,
            version,
        }
    }

    /// The process-wide document-lock key for one row.
    pub fn lock_key(&self, id: &str) -> String {
        format!("{}\u{1f}{id}", self.prefix)
    }
}

/// The collection document identity and per-row metadata.
#[derive(Debug, Clone)]
pub struct DocumentWrite {
    pub schema: CollectionSchema,
    pub id: String,
    /// `Some` stores the final document; `None` deletes it.
    pub value: Option<JsonValue>,
}

/// A read the write decided on: the document must still hold `expected` bytes
/// (the exact stored JSON token) at the moment the batch commits, or be absent
/// when `expected` is `None`.
#[derive(Debug, Clone)]
pub struct WriteGuard {
    pub schema: CollectionSchema,
    pub id: String,
    pub expected: Option<Vec<u8>>,
}

/// One mutation of an atomic document batch in the aggregate document
/// keyspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentMutation {
    Put { key: String, value: Vec<u8> },
    Delete { key: String },
}

/// The state a [`DocumentStore::atomic_batch`] requires a key to hold at the
/// moment its mutations commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentGuard {
    pub key: String,
    pub expected: Option<Vec<u8>>,
}

impl DocumentGuard {
    pub fn holds(key: impl Into<String>, expected: impl Into<Vec<u8>>) -> Self {
        Self {
            key: key.into(),
            expected: Some(expected.into()),
        }
    }

    pub fn absent(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            expected: None,
        }
    }

    pub fn matches(&self, stored: Option<&[u8]>) -> bool {
        match (&self.expected, stored) {
            (None, None) => true,
            (Some(expected), Some(stored)) => expected.as_slice() == stored,
            _ => false,
        }
    }
}

/// One stable view of a key set and a key-prefix range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreView {
    pub values: Vec<Option<Vec<u8>>>,
    pub entries: Vec<(String, Vec<u8>)>,
}

/// How many samples stable reads take before reporting that the store kept
/// moving.
pub const STABLE_READ_ATTEMPTS: usize = 64;

/// A store backend's self-reported footprint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StorageUsage {
    pub kind: String,
    pub used_bytes: Option<u64>,
}

/// The aggregate document port: a byte-keyed document family with stable
/// snapshot reads and guarded atomic batches.
#[async_trait]
pub trait DocumentStore: Send + Sync {
    async fn read_many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>>;
    async fn scan_prefix(&self, prefix: &str) -> Result<Vec<(String, Vec<u8>)>>;
    async fn scan_range(
        &self,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>>;

    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        for _ in 0..STABLE_READ_ATTEMPTS {
            let before = self.read_many(keys).await?;
            let after = self.read_many(keys).await?;
            if before == after {
                return Ok(before);
            }
            tokio::task::yield_now().await;
        }
        Err(StoreError::Store(format!(
            "document keys did not reach one stable version across \
             {STABLE_READ_ATTEMPTS} samples"
        )))
    }

    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<StoreView> {
        for _ in 0..STABLE_READ_ATTEMPTS {
            let before = self.read_many(keys).await?;
            let entries = self.scan_prefix(prefix).await?;
            let after = self.read_many(keys).await?;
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
            "document view did not reach one stable version across \
             {STABLE_READ_ATTEMPTS} samples"
        )))
    }

    /// Apply every mutation atomically if and only if every guard holds.
    async fn atomic_batch(
        &self,
        guards: &[DocumentGuard],
        mutations: &[DocumentMutation],
    ) -> Result<bool>;
}

/// The storage backend contract used by the workflow kernel.
///
/// Every operation is scoped to a [`CollectionSchema`]; the backend owns the
/// persistence strategy (documents in memory, SeaORM tables, or schema-to-KV
/// keys). `apply` is the single atomic mutation primitive: it commits the
/// collection writes, the collection guards and any aggregate-document guards
/// in one transaction/atomic step, so a fenced store can add its lease guard
/// to every mutation without splitting the atomic unit.
#[async_trait]
pub trait Storage: Send + Sync {
    fn documents(&self) -> Arc<dyn DocumentStore>;

    async fn fetch(
        &self,
        schema: &CollectionSchema,
        id: &str,
    ) -> Result<Option<(JsonValue, Vec<u8>)>>;

    async fn query(&self, schema: &CollectionSchema, query: &Query) -> Result<PageData<JsonValue>>;

    async fn query_all(&self, schema: &CollectionSchema, query: &Query) -> Result<Vec<JsonValue>>;

    async fn matching_ids(
        &self,
        schema: &CollectionSchema,
        filter: Option<&Filter>,
    ) -> Result<Vec<String>>;

    async fn find_matching(
        &self,
        schema: &CollectionSchema,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
    ) -> Result<Option<JsonValue>>;

    /// Apply `writes` atomically iff every collection guard (`guards`) and
    /// every aggregate-document guard (`doc_guards`) still holds. Returns
    /// `false` with nothing applied when any guard moved.
    async fn apply(
        &self,
        writes: &[DocumentWrite],
        guards: &[WriteGuard],
        doc_guards: &[DocumentGuard],
    ) -> Result<bool>;

    async fn rebuild_index(&self, schema: &CollectionSchema) -> Result<usize>;

    async fn usage(&self) -> Result<Option<StorageUsage>> {
        Ok(None)
    }

    async fn flush(&self) -> Result<()> {
        Ok(())
    }

    fn saturated(&self) -> bool {
        false
    }
}

/// The built-in collection prefixes the engine's row models use.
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

/// Conversion into a backend handle for `Store::new` / `EngineBuilder::set_store`.
pub trait IntoStorage {
    fn into_storage(self) -> Arc<dyn Storage>;
}

impl IntoStorage for Arc<dyn Storage> {
    fn into_storage(self) -> Arc<dyn Storage> {
        self
    }
}

impl<T> IntoStorage for Arc<T>
where
    T: Storage + 'static,
{
    fn into_storage(self) -> Arc<dyn Storage> {
        self
    }
}

impl IntoStorage for Arc<dyn crate::kv::KvStore> {
    fn into_storage(self) -> Arc<dyn Storage> {
        Arc::new(crate::kv::KvStorage::new(self))
    }
}

/// Conversion into the aggregate document port used by the scheduler shell.
pub trait IntoDocumentStore {
    fn into_document_store(self) -> Arc<dyn DocumentStore>;
}

impl IntoDocumentStore for Arc<dyn DocumentStore> {
    fn into_document_store(self) -> Arc<dyn DocumentStore> {
        self
    }
}

impl<T> IntoDocumentStore for Arc<T>
where
    T: DocumentStore + 'static,
{
    fn into_document_store(self) -> Arc<dyn DocumentStore> {
        self
    }
}

impl IntoDocumentStore for Arc<dyn crate::kv::KvStore> {
    fn into_document_store(self) -> Arc<dyn DocumentStore> {
        Arc::new(crate::kv::KvDocumentStore::new(self))
    }
}

/// A collection's identity and index metadata.
pub trait DbCollectionIden {
    fn iden() -> String;
    fn indexed_fields() -> &'static [&'static str] {
        &[]
    }
    fn ordered_index_fields() -> &'static [&'static str] {
        &[]
    }
    fn version() -> i32 {
        0
    }

    fn upcast_current(mut value: JsonValue) -> Result<Self>
    where
        Self: DeserializeOwned,
    {
        if let JsonValue::Object(ref mut map) = value {
            map.entry("v".to_string())
                .or_insert_with(|| JsonValue::Number(serde_json::Number::from(0)));
        }
        serde_json::from_value(value).map_err(|error| StoreError::Store(error.to_string()))
    }

    fn upcast(value: JsonValue) -> Result<Self>
    where
        Self: DeserializeOwned,
    {
        Self::upcast_current(value)
    }
}

/// One collection of documents, each with an id and the index rows derived
/// from its indexed fields.
#[async_trait]
pub trait DbCollection: Send + Sync {
    type Item;
    async fn exists(&self, id: &str) -> Result<bool>;
    async fn find(&self, id: &str) -> Result<Option<Self::Item>>;
    async fn query(&self, query: &Query) -> Result<PageData<Self::Item>>;
    async fn query_all(&self, query: &Query) -> Result<Vec<Self::Item>>;
    async fn matching_ids(&self, filter: Option<&Filter>) -> Result<Vec<String>>;
    async fn delete_all(&self, filter: Option<&Filter>) -> Result<()> {
        for id in self.matching_ids(filter).await? {
            self.delete(&id).await?;
        }
        Ok(())
    }
    async fn find_matching(
        &self,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a Self::Item) -> bool + Sync),
    ) -> Result<Option<Self::Item>>;
    async fn create(&self, data: &Self::Item) -> Result<bool>;
    async fn upsert(&self, data: &Self::Item) -> Result<bool>;
    async fn delete(&self, id: &str) -> Result<bool>;
    async fn update_guarded(&self, data: &Self::Item, expected: &Self::Item) -> Result<bool>;
}

/// A projection's already-read view of the stored row.
pub enum ProjectionHint<T> {
    Absent,
    Existing(T, Vec<u8>),
}

/// Outcome of a conditional projection write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConditionalWrite {
    Applied,
    Unchanged,
    Stale,
}

/// Process-wide registry of per-document mutation locks.
static DOC_LOCKS: LazyLock<DocLockRegistry> = LazyLock::new(DocLockRegistry::default);

#[cfg(test)]
pub(crate) fn doc_lock_registered(key: &str) -> bool {
    DOC_LOCKS.entries.lock().contains_key(key)
}

#[derive(Default)]
struct DocLockRegistry {
    entries: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

/// Document locks held by one read-modify-write, released on drop.
pub struct DocLocks {
    locks: Vec<DocLock>,
}

struct DocLock {
    registry: &'static DocLockRegistry,
    key: String,
    entry: Option<Arc<AsyncMutex<()>>>,
    guard: Option<OwnedMutexGuard<()>>,
}

/// Lock every document key for a read-modify-write (ascending order,
/// deduplicated, so different discovery orders cannot deadlock).
pub async fn lock_docs(keys: impl IntoIterator<Item = String>) -> DocLocks {
    let mut keys: Vec<String> = keys.into_iter().collect();
    keys.sort_unstable();
    keys.dedup();

    let registry: &'static DocLockRegistry = &DOC_LOCKS;
    let mut locks = Vec::with_capacity(keys.len());
    for key in keys {
        locks.push(DocLock::acquire(registry, key).await);
    }
    DocLocks { locks }
}

impl DocLocks {
    /// Extend an already-held lock set with more keys.
    pub async fn lock_more(&mut self, keys: impl IntoIterator<Item = String>) {
        self.locks.extend(lock_docs(keys).await.locks);
    }
}

impl DocLock {
    async fn acquire(registry: &'static DocLockRegistry, key: String) -> Self {
        let entry = {
            let mut entries = registry.entries.lock();
            entries.entry(key.clone()).or_default().clone()
        };
        let guard = entry.clone().lock_owned().await;
        Self {
            registry,
            key,
            entry: Some(entry),
            guard: Some(guard),
        }
    }
}

impl Drop for DocLock {
    fn drop(&mut self) {
        drop(self.guard.take());
        drop(self.entry.take());
        let mut entries = self.registry.entries.lock();
        if entries
            .get(&self.key)
            .is_some_and(|entry| Arc::strong_count(entry) == 1)
        {
            entries.remove(&self.key);
        }
    }
}

/// A typed collection over the schema-level [`Storage`] port.
pub struct TypedCollection<T> {
    storage: Arc<dyn Storage>,
    schema: CollectionSchema,
    _t: PhantomData<T>,
}

impl<T> Clone for TypedCollection<T> {
    fn clone(&self) -> Self {
        Self {
            storage: self.storage.clone(),
            schema: self.schema.clone(),
            _t: PhantomData,
        }
    }
}

impl<T> TypedCollection<T> {
    pub fn new(storage: Arc<dyn Storage>, schema: CollectionSchema) -> Self {
        Self {
            storage,
            schema,
            _t: PhantomData,
        }
    }

    pub fn storage(&self) -> Arc<dyn Storage> {
        self.storage.clone()
    }

    pub fn schema(&self) -> &CollectionSchema {
        &self.schema
    }

    pub fn lock_key(&self, id: &str) -> String {
        self.schema.lock_key(id)
    }

    /// The full document write for `data` (`None` deletes via [`Self::delete_write`]).
    pub fn write_of(&self, data: &T) -> Result<DocumentWrite>
    where
        T: Serialize,
    {
        let json = serde_json::to_value(data).map_err(map_db_err)?;
        let id = extract_id(&json)?;
        Ok(DocumentWrite {
            schema: self.schema.clone(),
            id,
            value: Some(json),
        })
    }

    pub fn delete_write(&self, id: &str) -> DocumentWrite {
        DocumentWrite {
            schema: self.schema.clone(),
            id: id.to_string(),
            value: None,
        }
    }

    pub fn write_guard(&self, id: &str, expected: Option<Vec<u8>>) -> WriteGuard {
        WriteGuard {
            schema: self.schema.clone(),
            id: id.to_string(),
            expected,
        }
    }

    pub async fn find_with_bytes(&self, id: &str) -> Result<Option<(T, Vec<u8>)>>
    where
        T: DbCollectionIden + DeserializeOwned,
    {
        let Some((json, bytes)) = self.storage.fetch(&self.schema, id).await? else {
            return Ok(None);
        };
        Ok(Some((T::upcast(json)?, bytes)))
    }

    pub async fn rebuild_index(&self) -> Result<usize> {
        self.storage.rebuild_index(&self.schema).await
    }
}

const CONDITIONAL_WRITE_ATTEMPTS: usize = 8;

impl<T> TypedCollection<T>
where
    T: DbCollectionIden
        + Serialize
        + DeserializeOwned
        + Send
        + Sync
        + Clone
        + Debug
        + PartialEq
        + 'static,
{
    /// The read model's conditional write: store `row` only when its source
    /// revision is strictly newer than the stored row's (or equal when
    /// `allow_equal` asks for an explicit repair).
    pub async fn write_if_newer_with<R, F>(
        &self,
        row: &T,
        revision: F,
        allow_equal: bool,
        hint: Option<ProjectionHint<T>>,
    ) -> Result<ConditionalWrite>
    where
        R: Ord,
        F: Fn(&T) -> Option<R>,
    {
        let json = serde_json::to_value(row).map_err(map_db_err)?;
        let id = extract_id(&json)?;
        let incoming = revision(row);
        let mut hint = hint;
        for _ in 0..CONDITIONAL_WRITE_ATTEMPTS {
            let _lock = lock_docs([self.schema.lock_key(&id)]).await;
            let (stored, stored_bytes) = match hint.take() {
                Some(ProjectionHint::Absent) => (None, None),
                Some(ProjectionHint::Existing(stored, bytes)) => (Some(stored), Some(bytes)),
                None => match self.storage.fetch(&self.schema, &id).await? {
                    Some((json, bytes)) => (Some(T::upcast(json)?), Some(bytes)),
                    None => (None, None),
                },
            };
            let Some(incoming) = incoming.as_ref() else {
                return Ok(ConditionalWrite::Stale);
            };
            if let Some(stored) = &stored {
                if stored == row {
                    return Ok(ConditionalWrite::Unchanged);
                }
                let newer = match revision(stored) {
                    None => true,
                    Some(stored) => *incoming > stored || (allow_equal && *incoming == stored),
                };
                if !newer {
                    return Ok(ConditionalWrite::Stale);
                }
            }
            let guard = self.write_guard(&id, stored_bytes);
            let write = DocumentWrite {
                schema: self.schema.clone(),
                id: id.clone(),
                value: Some(json.clone()),
            };
            if self.storage.apply(&[write], &[guard], &[]).await? {
                return Ok(ConditionalWrite::Applied);
            }
        }
        Err(StoreError::Store(format!(
            "projection write for {id:?} kept losing its guard"
        )))
    }
}

#[async_trait]
impl<T> DbCollection for TypedCollection<T>
where
    T: DbCollectionIden + Serialize + DeserializeOwned + Send + Sync + Clone + Debug + 'static,
{
    type Item = T;

    async fn exists(&self, id: &str) -> Result<bool> {
        Ok(self.storage.fetch(&self.schema, id).await?.is_some())
    }

    async fn find(&self, id: &str) -> Result<Option<Self::Item>> {
        Ok(self.find_with_bytes(id).await?.map(|(row, _)| row))
    }

    async fn query(&self, query: &Query) -> Result<PageData<Self::Item>> {
        let page = self.storage.query(&self.schema, query).await?;
        let PageData {
            count,
            page_num,
            page_count,
            page_size,
            rows,
        } = page;
        let rows = rows
            .into_iter()
            .map(T::upcast)
            .collect::<Result<Vec<_>>>()?;
        Ok(PageData {
            count,
            page_num,
            page_count,
            page_size,
            rows,
        })
    }

    async fn query_all(&self, query: &Query) -> Result<Vec<Self::Item>> {
        self.storage
            .query_all(&self.schema, query)
            .await?
            .into_iter()
            .map(T::upcast)
            .collect()
    }

    async fn matching_ids(&self, filter: Option<&Filter>) -> Result<Vec<String>> {
        self.storage.matching_ids(&self.schema, filter).await
    }

    async fn find_matching(
        &self,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a Self::Item) -> bool + Sync),
    ) -> Result<Option<Self::Item>> {
        let found = self
            .storage
            .find_matching(&self.schema, query, &|json| {
                let row = T::upcast(json.clone())?;
                Ok(pred(&row))
            })
            .await?;
        found.map(T::upcast).transpose()
    }

    async fn create(&self, data: &Self::Item) -> Result<bool> {
        let write = self.write_of(data)?;
        let id = write.id.clone();
        let _lock = lock_docs([self.schema.lock_key(&id)]).await;
        let guard = self.write_guard(&id, None);
        self.storage.apply(&[write], &[guard], &[]).await
    }

    async fn upsert(&self, data: &Self::Item) -> Result<bool> {
        let write = self.write_of(data)?;
        let id = write.id.clone();
        let _lock = lock_docs([self.schema.lock_key(&id)]).await;
        self.storage.apply(&[write], &[], &[]).await
    }

    async fn delete(&self, id: &str) -> Result<bool> {
        let _lock = lock_docs([self.schema.lock_key(id)]).await;
        let write = self.delete_write(id);
        self.storage.apply(&[write], &[], &[]).await?;
        Ok(true)
    }

    async fn update_guarded(&self, data: &Self::Item, expected: &Self::Item) -> Result<bool> {
        let write = self.write_of(data)?;
        let id = write.id.clone();
        let old_json = serde_json::to_value(expected).map_err(map_db_err)?;
        let expected_bytes = serde_json::to_vec(&old_json).map_err(map_db_err)?;
        let _lock = lock_docs([self.schema.lock_key(&id)]).await;
        let guard = self.write_guard(&id, Some(expected_bytes));
        self.storage.apply(&[write], &[guard], &[]).await
    }
}

pub(crate) fn map_db_err(error: impl std::fmt::Display) -> StoreError {
    StoreError::Store(error.to_string())
}

pub fn extract_id(json: &JsonValue) -> Result<String> {
    json.get("id")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| StoreError::Store("missing id field".to_string()))
}

/// Evaluate one query over a collection's documents (the shared pure
/// implementation used by the in-memory and SQL backends; the KV backend uses
/// its index keys and falls back to the same semantics).
pub(crate) fn evaluate_query(
    docs: &[(String, JsonValue)],
    query: &Query,
) -> Result<PageData<JsonValue>> {
    if query.limit == 0 {
        return Err(StoreError::Store(
            "query limit must be greater than 0".to_string(),
        ));
    }
    validate_filter(query.filter.as_ref())?;
    let mut matched: Vec<(String, JsonValue)> = docs
        .iter()
        .filter(|(_, doc)| matches_filter(query.filter.as_ref(), doc))
        .cloned()
        .collect();
    matched.sort_by(|left, right| left.0.cmp(&right.0));
    let count = matched.len();
    let mut rows: Vec<JsonValue> = matched.into_iter().map(|(_, doc)| doc).collect();
    if !query.order_by.is_empty() {
        rows.sort_by(|left, right| cmp_order_docs(left, right, &query.order_by));
    }
    let rows = rows
        .into_iter()
        .skip(query.offset)
        .take(query.limit)
        .collect();
    Ok(PageData {
        count,
        page_num: query.offset.checked_div(query.limit).map_or(1, |n| n + 1),
        page_count: count.div_ceil(query.limit),
        page_size: query.limit,
        rows,
    })
}

pub(crate) fn evaluate_query_all(
    docs: &[(String, JsonValue)],
    query: &Query,
) -> Result<Vec<JsonValue>> {
    validate_filter(query.filter.as_ref())?;
    let mut rows: Vec<JsonValue> = docs
        .iter()
        .filter(|(_, doc)| matches_filter(query.filter.as_ref(), doc))
        .map(|(_, doc)| doc.clone())
        .collect();
    if !query.order_by.is_empty() {
        rows.sort_by(|left, right| cmp_order_docs(left, right, &query.order_by));
    }
    Ok(rows)
}

pub(crate) fn evaluate_matching_ids(
    docs: &[(String, JsonValue)],
    filter: Option<&Filter>,
) -> Result<Vec<String>> {
    validate_filter(filter)?;
    let mut ids: Vec<String> = docs
        .iter()
        .filter(|(_, doc)| matches_filter(filter, doc))
        .map(|(id, _)| id.clone())
        .collect();
    ids.sort();
    Ok(ids)
}

pub(crate) fn evaluate_find_matching(
    docs: &[(String, JsonValue)],
    query: &Query,
    pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
) -> Result<Option<JsonValue>> {
    validate_filter(query.filter.as_ref())?;
    let mut matched: Vec<&(String, JsonValue)> = docs
        .iter()
        .filter(|(_, doc)| matches_filter(query.filter.as_ref(), doc))
        .collect();
    matched.sort_by(|left, right| left.0.cmp(&right.0));
    for (_, doc) in matched {
        if pred(doc)? {
            return Ok(Some(doc.clone()));
        }
    }
    Ok(None)
}

pub(crate) fn validate_filter(filter: Option<&Filter>) -> Result<()> {
    if let Some(filter) = filter {
        validate_filter_node(filter)?;
    }
    Ok(())
}

fn validate_filter_node(filter: &Filter) -> Result<()> {
    for cond in &filter.exprs {
        match cond {
            FilterExpr::Expr(expr) => match &expr.op {
                ExprOp::Between => {
                    let arr = expr.value.as_array().map(Vec::as_slice).unwrap_or(&[]);
                    if arr.len() < 2 {
                        return Err(StoreError::Store(
                            "Between operator requires an array of two values".to_string(),
                        ));
                    }
                }
                ExprOp::In if expr.value.as_array().is_none_or(|a| a.is_empty()) => {
                    return Err(StoreError::Store(
                        "In operator requires a non-empty array".to_string(),
                    ));
                }
                _ => {}
            },
            FilterExpr::Filter(inner) => validate_filter_node(inner)?,
        }
    }
    Ok(())
}

pub(crate) fn matches_filter(filter: Option<&Filter>, doc: &JsonValue) -> bool {
    match filter {
        None => true,
        Some(filter) => matches_filter_node(filter, doc),
    }
}

fn matches_filter_node(filter: &Filter, doc: &JsonValue) -> bool {
    if filter.exprs.is_empty() {
        return false;
    }
    match filter.r#type {
        FilterType::And => filter.exprs.iter().all(|cond| match cond {
            FilterExpr::Expr(expr) => match doc.get(&expr.key) {
                Some(value) => expr.op(value, &expr.value),
                None => false,
            },
            FilterExpr::Filter(inner) => matches_filter_node(inner, doc),
        }),
        FilterType::Or => filter.exprs.iter().any(|cond| match cond {
            FilterExpr::Expr(expr) => match doc.get(&expr.key) {
                Some(value) => expr.op(value, &expr.value),
                None => false,
            },
            FilterExpr::Filter(inner) => matches_filter_node(inner, doc),
        }),
    }
}
