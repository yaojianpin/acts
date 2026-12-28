//! The exclusive database lease: one live instance per database, enforced on
//! every write with a fencing token.
//!
//! The lease is a single aggregate document ([`LEASE_KEY`]) holding a
//! [`LeaseRecord`]. Every transition (acquire, renew, release) is one guarded
//! [`DocumentStore::atomic_batch`] against that row, and every write of a
//! fenced [`Storage`] view carries the lease row as an extra
//! [`DocumentGuard`] inside the same atomic unit.

use crate::error::{Result, StoreError};
use crate::query::{Filter, Query};
use crate::storage::{
    CollectionSchema, DocumentGuard, DocumentMutation, DocumentStore, DocumentWrite, PageData,
    Storage, StorageUsage, StoreView, WriteGuard,
};
use async_trait::async_trait;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

/// The key the lease row lives under.
pub const LEASE_KEY: &str = "__acts_lease__";

/// Default time an unrenewed lease stays valid.
pub const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(30);

/// Default renewal interval — a third of the default TTL.
pub const DEFAULT_LEASE_RENEW: Duration = Duration::from_secs(10);

const ACQUIRE_ATTEMPTS: usize = 8;

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// The lease row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRecord {
    pub owner: String,
    pub fence: u64,
    pub expires_at: i64,
}

impl LeaseRecord {
    pub fn is_expired_at(&self, now_millis: i64) -> bool {
        now_millis >= self.expires_at
    }

    fn vacant(fence: u64) -> Self {
        Self {
            owner: String::new(),
            fence,
            expires_at: 0,
        }
    }

    pub fn is_vacant(&self) -> bool {
        self.owner.is_empty()
    }

    pub fn describe(&self) -> String {
        if self.is_vacant() {
            return format!("released (fence={})", self.fence);
        }
        let remaining = self.expires_at.saturating_sub(now_millis());
        format!(
            "owner={} fence={} expires_in={}s",
            self.owner,
            self.fence,
            remaining.div_euclid(1000)
        )
    }
}

#[derive(Debug)]
struct HeldRow {
    record: LeaseRecord,
    bytes: Vec<u8>,
}

struct LeaseInner {
    store: Arc<dyn Storage>,
    owner: String,
    ttl_millis: i64,
    held: RwLock<Option<HeldRow>>,
    lost: AtomicBool,
    shutdown: Mutex<Option<CancellationToken>>,
}

impl LeaseInner {
    fn held_bytes(&self) -> Option<Vec<u8>> {
        self.held.read().as_ref().map(|row| row.bytes.clone())
    }

    fn guard(&self) -> Result<DocumentGuard> {
        match self.held_bytes() {
            Some(bytes) => Ok(DocumentGuard::holds(LEASE_KEY, bytes)),
            None => Err(StoreError::LeaseLost),
        }
    }

    fn mark_lost(&self) {
        self.lost.store(true, Ordering::SeqCst);
        *self.held.write() = None;
        let shutdown = self.shutdown.lock();
        if let Some(token) = shutdown.as_ref() {
            token.cancel();
        }
    }

    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    fn register_shutdown(&self, token: &CancellationToken) {
        *self.shutdown.lock() = Some(token.clone());
        if self.is_lost() {
            token.cancel();
        }
    }

    fn install(&self, record: LeaseRecord, bytes: Vec<u8>) {
        self.lost.store(false, Ordering::SeqCst);
        *self.held.write() = Some(HeldRow { record, bytes });
    }

    async fn read_row(&self) -> Result<Option<Vec<u8>>> {
        let documents = self.store.documents();
        let values = documents.read_many(&[LEASE_KEY.to_string()]).await?;
        Ok(values.into_iter().next().flatten())
    }

    async fn lease_row_is_ours(&self) -> Result<bool> {
        let expected = self.held_bytes();
        let stored = self.read_row().await?;
        Ok(expected.is_some() && expected.as_deref() == stored.as_deref())
    }
}

/// An exclusive lease on one database, held by one instance.
pub struct DbLease {
    inner: Arc<LeaseInner>,
}

impl std::fmt::Debug for DbLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbLease")
            .field("owner", &self.inner.owner)
            .field("fence", &self.fence())
            .field("expires_at", &self.expires_at())
            .field("lost", &self.inner.is_lost())
            .finish()
    }
}

impl DbLease {
    pub async fn acquire(
        store: Arc<dyn Storage>,
        owner: &str,
        ttl: Duration,
    ) -> Result<Option<Self>> {
        Self::acquire_at(store, owner, ttl, now_millis()).await
    }

    pub async fn acquire_at(
        store: Arc<dyn Storage>,
        owner: &str,
        ttl: Duration,
        now_millis: i64,
    ) -> Result<Option<Self>> {
        let ttl_millis = ttl_to_millis(ttl);
        let inner = Arc::new(LeaseInner {
            store,
            owner: owner.to_string(),
            ttl_millis,
            held: RwLock::new(None),
            lost: AtomicBool::new(false),
            shutdown: Mutex::new(None),
        });

        for _ in 0..ACQUIRE_ATTEMPTS {
            let stored = inner.read_row().await?;
            let (guard, fence) = match stored.as_deref().map(parse_record) {
                None => (DocumentGuard::absent(LEASE_KEY), 1),
                Some(Ok(current)) if current.is_expired_at(now_millis) => (
                    DocumentGuard::holds(LEASE_KEY, stored.clone().unwrap_or_default()),
                    current.fence.checked_add(1).ok_or_else(|| {
                        StoreError::Store(
                            "database lease fence overflow: the lease row is corrupt".to_string(),
                        )
                    })?,
                ),
                Some(Ok(_)) => return Ok(None),
                Some(Err(err)) => {
                    warn!(error = %err, "unreadable database lease row; treating it as held");
                    return Ok(None);
                }
            };
            let record = LeaseRecord {
                owner: owner.to_string(),
                fence,
                expires_at: expiry_from(now_millis, ttl_millis),
            };
            let bytes = serde_json::to_vec(&record).map_err(map_serde_err)?;
            let mutations = [DocumentMutation::Put {
                key: LEASE_KEY.to_string(),
                value: bytes.clone(),
            }];
            if inner
                .store
                .documents()
                .atomic_batch(&[guard], &mutations)
                .await?
            {
                inner.install(record, bytes);
                info!(owner = %owner, fence, "database lease acquired");
                return Ok(Some(Self { inner }));
            }
            continue;
        }
        Err(StoreError::Store(
            "could not acquire the database lease: the lease row kept changing under it \
             (another instance is restarting repeatedly)"
                .to_string(),
        ))
    }

    pub fn owner(&self) -> &str {
        &self.inner.owner
    }

    pub fn fence(&self) -> u64 {
        self.inner
            .held
            .read()
            .as_ref()
            .map(|row| row.record.fence)
            .unwrap_or(0)
    }

    pub fn expires_at(&self) -> i64 {
        self.inner
            .held
            .read()
            .as_ref()
            .map(|row| row.record.expires_at)
            .unwrap_or(0)
    }

    pub fn is_lost(&self) -> bool {
        self.inner.is_lost()
    }

    pub async fn renew(&self) -> Result<()> {
        self.renew_at(now_millis()).await
    }

    pub async fn renew_at(&self, new_now: i64) -> Result<()> {
        if self.inner.is_lost() {
            return Err(StoreError::LeaseLost);
        }
        let (guard, record, bytes) = {
            let held = self.inner.held.read();
            let Some(row) = held.as_ref() else {
                return Err(StoreError::LeaseLost);
            };
            let record = LeaseRecord {
                owner: row.record.owner.clone(),
                fence: row.record.fence,
                expires_at: expiry_from(new_now, self.inner.ttl_millis),
            };
            let bytes = serde_json::to_vec(&record).map_err(map_serde_err)?;
            (
                DocumentGuard::holds(LEASE_KEY, row.bytes.clone()),
                record,
                bytes,
            )
        };
        let mutations = [DocumentMutation::Put {
            key: LEASE_KEY.to_string(),
            value: bytes.clone(),
        }];
        if self
            .inner
            .store
            .documents()
            .atomic_batch(&[guard], &mutations)
            .await?
        {
            *self.inner.held.write() = Some(HeldRow { record, bytes });
            return Ok(());
        }
        self.inner.mark_lost();
        error!(
            owner = %self.inner.owner,
            fence = self.fence(),
            "database lease taken over: this instance stops writing"
        );
        Err(StoreError::LeaseLost)
    }

    pub fn is_expired_at(&self, now_millis: i64) -> bool {
        self.inner
            .held
            .read()
            .as_ref()
            .is_some_and(|row| row.record.is_expired_at(now_millis))
    }

    pub fn is_expired(&self) -> bool {
        self.is_lost() || self.is_expired_at(now_millis())
    }

    pub async fn release(&self) -> Result<()> {
        let Some(bytes) = self.inner.held_bytes() else {
            self.inner.mark_lost();
            return Ok(());
        };
        let fence = self.fence();
        let guard = DocumentGuard::holds(LEASE_KEY, bytes);
        let vacant = LeaseRecord::vacant(fence);
        let vacancy = serde_json::to_vec(&vacant).map_err(map_serde_err)?;
        let outcome = self
            .inner
            .store
            .documents()
            .atomic_batch(
                &[guard],
                &[DocumentMutation::Put {
                    key: LEASE_KEY.to_string(),
                    value: vacancy,
                }],
            )
            .await;
        self.inner.mark_lost();
        match outcome {
            Ok(true) => {
                info!(owner = %self.inner.owner, fence, "database lease released");
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// The store the engine must run on: reads pass through, every write is
    /// committed only while this lease still holds the row.
    pub fn fenced(&self) -> Arc<dyn Storage> {
        Arc::new(FencedStore {
            inner: self.inner.store.clone(),
            lease: self.inner.clone(),
        })
    }
}

/// A [`Storage`] view that refuses to write for an instance whose lease is
/// gone.
pub struct FencedStore {
    inner: Arc<dyn Storage>,
    lease: Arc<LeaseInner>,
}

impl FencedStore {
    fn lease_guard(&self) -> Result<DocumentGuard> {
        self.lease.guard()
    }
}

#[async_trait]
impl Storage for FencedStore {
    fn documents(&self) -> Arc<dyn DocumentStore> {
        Arc::new(FencedDocuments {
            inner: self.inner.documents(),
            lease: self.lease.clone(),
        })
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
        if self.lease.is_lost() {
            return Err(StoreError::LeaseLost);
        }
        let mut all = Vec::with_capacity(doc_guards.len() + 1);
        all.push(self.lease_guard()?);
        all.extend(doc_guards.iter().cloned());
        if self.inner.apply(writes, guards, &all).await? {
            return Ok(true);
        }
        if self.lease.lease_row_is_ours().await? {
            Ok(false)
        } else {
            self.lease.mark_lost();
            error!(
                owner = %self.lease.owner,
                "database lease no longer held: refusing to write"
            );
            Err(StoreError::LeaseLost)
        }
    }

    async fn rebuild_index(&self, schema: &CollectionSchema) -> Result<usize> {
        if self.lease.is_lost() {
            return Err(StoreError::LeaseLost);
        }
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

struct FencedDocuments {
    inner: Arc<dyn DocumentStore>,
    lease: Arc<LeaseInner>,
}

#[async_trait]
impl DocumentStore for FencedDocuments {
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
        if self.lease.is_lost() {
            return Err(StoreError::LeaseLost);
        }
        let mut all = Vec::with_capacity(guards.len() + 1);
        all.push(self.lease.guard()?);
        all.extend(guards.iter().cloned());
        if self.inner.atomic_batch(&all, mutations).await? {
            return Ok(true);
        }
        if self.lease.lease_row_is_ours().await? {
            Ok(false)
        } else {
            self.lease.mark_lost();
            error!(
                owner = %self.lease.owner,
                "database lease no longer held: refusing to write"
            );
            Err(StoreError::LeaseLost)
        }
    }
}

/// Keeps a lease alive: renews it every `interval` and stops the engine when
/// it cannot.
pub struct LeaseKeeper {
    handle: tokio::task::JoinHandle<()>,
    lease: Arc<DbLease>,
    shutdown: CancellationToken,
}

impl LeaseKeeper {
    pub fn start(lease: Arc<DbLease>, interval: Duration, shutdown: CancellationToken) -> Self {
        lease.inner.register_shutdown(&shutdown);
        let task_lease = lease.clone();
        let task_shutdown = shutdown.clone();
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = task_shutdown.cancelled() => {
                        if let Err(err) = task_lease.release().await {
                            warn!(error = %err, "database lease release failed");
                        }
                        break;
                    }
                    _ = ticker.tick() => {
                        if task_lease.is_lost() {
                            break;
                        }
                        match task_lease.renew().await {
                            Ok(()) => {}
                            Err(StoreError::LeaseLost) => {
                                task_shutdown.cancel();
                                break;
                            }
                            Err(err) => {
                                if task_lease.is_expired() {
                                    task_lease.inner.mark_lost();
                                    task_shutdown.cancel();
                                    break;
                                }
                                warn!(error = %err, "database lease renewal failed; retrying");
                            }
                        }
                    }
                }
            }
        });
        Self {
            handle,
            lease,
            shutdown,
        }
    }

    pub fn lease(&self) -> &Arc<DbLease> {
        &self.lease
    }

    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }

    pub async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.handle.await;
    }
}

fn parse_record(bytes: &[u8]) -> Result<LeaseRecord> {
    serde_json::from_slice(bytes).map_err(map_serde_err)
}

fn expiry_from(now_millis: i64, ttl_millis: i64) -> i64 {
    now_millis.saturating_add(ttl_millis)
}

fn ttl_to_millis(ttl: Duration) -> i64 {
    i64::try_from(ttl.as_millis()).unwrap_or(i64::MAX)
}

fn map_serde_err(err: serde_json::Error) -> StoreError {
    StoreError::Store(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;
    use crate::storage::{DocumentWrite, WriteGuard};
    use serde_json::json;

    fn memory_store() -> Arc<dyn Storage> {
        Arc::new(MemoryStore::new())
    }

    async fn lease_row(store: &Arc<dyn Storage>) -> Option<Vec<u8>> {
        store
            .documents()
            .read_many(&[LEASE_KEY.to_string()])
            .await
            .unwrap()
            .into_iter()
            .next()
            .flatten()
    }

    #[tokio::test]
    async fn acquire_is_exclusive_and_release_advances_the_fence() {
        let store = memory_store();
        let lease = DbLease::acquire_at(store.clone(), "one", Duration::from_secs(30), 1_000)
            .await
            .unwrap()
            .expect("first owner acquires");
        assert_eq!(lease.owner(), "one");
        assert_eq!(lease.fence(), 1);
        assert!(lease_row(&store).await.is_some());

        assert!(
            DbLease::acquire_at(store.clone(), "two", Duration::from_secs(30), 2_000)
                .await
                .unwrap()
                .is_none(),
            "a live owner is not displaced"
        );

        lease.release().await.unwrap();
        assert!(lease.is_lost());
        let row = lease_row(&store).await.expect("release keeps a vacant row");
        let record: LeaseRecord = serde_json::from_slice(&row).unwrap();
        assert!(record.is_vacant());

        let next = DbLease::acquire_at(store, "two", Duration::from_secs(30), 3_000)
            .await
            .unwrap()
            .expect("vacant lease acquires");
        assert_eq!(next.fence(), 2);
    }

    #[tokio::test]
    async fn expiry_allows_takeover_and_fences_the_old_owner() {
        let store = memory_store();
        let old = DbLease::acquire_at(store.clone(), "old", Duration::from_secs(30), 10_000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(old.fence(), 1);
        assert!(!old.is_expired_at(39_999));

        let new = DbLease::acquire_at(store.clone(), "new", Duration::from_secs(30), 40_000)
            .await
            .unwrap()
            .expect("expired lease is taken over");
        assert_eq!(new.fence(), 2);
        let row = lease_row(&store).await.unwrap();
        let record: LeaseRecord = serde_json::from_slice(&row).unwrap();
        assert_eq!(record.owner, "new");

        let err = old.renew_at(40_000).await.unwrap_err();
        assert!(matches!(err, StoreError::LeaseLost));
        assert!(old.is_lost());
    }

    #[tokio::test]
    async fn renew_extends_the_lease_while_it_is_held() {
        let store = memory_store();
        let lease = DbLease::acquire_at(store.clone(), "one", Duration::from_secs(30), 1_000)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lease.expires_at(), 31_000);

        lease.renew_at(20_000).await.unwrap();
        assert_eq!(lease.expires_at(), 50_000);
        assert!(!lease.is_lost());
        let row = lease_row(&store).await.unwrap();
        let record: LeaseRecord = serde_json::from_slice(&row).unwrap();
        assert_eq!(record.owner, "one");
        assert_eq!(record.fence, 1);
        assert_eq!(record.expires_at, 50_000);
    }

    #[tokio::test]
    async fn fenced_writes_require_the_lease_and_distinguish_conflicts() {
        let store = memory_store();
        let lease = DbLease::acquire_at(store.clone(), "one", Duration::from_secs(30), 1_000)
            .await
            .unwrap()
            .unwrap();
        let fenced = lease.fenced();
        let schema = CollectionSchema::new("items", &[], &[], 1);
        let write = DocumentWrite {
            schema: schema.clone(),
            id: "a".into(),
            value: Some(json!({"v": 1})),
        };

        assert!(
            fenced
                .apply(std::slice::from_ref(&write), &[], &[])
                .await
                .unwrap()
        );
        // A conflicting caller guard is a no-op, not lease loss.
        let conflict = WriteGuard {
            schema: schema.clone(),
            id: "a".into(),
            expected: Some(b"not the stored bytes".to_vec()),
        };
        assert!(
            !fenced
                .apply(std::slice::from_ref(&write), &[conflict], &[])
                .await
                .unwrap()
        );
        assert!(!lease.is_lost());

        assert!(
            fenced
                .documents()
                .atomic_batch(
                    &[],
                    &[DocumentMutation::Put {
                        key: "fenced-doc".into(),
                        value: b"value".to_vec(),
                    }],
                )
                .await
                .unwrap()
        );

        let _new = DbLease::acquire_at(store, "two", Duration::from_secs(30), 40_000)
            .await
            .unwrap()
            .expect("expired lease is taken over");
        let err = fenced.apply(&[write], &[], &[]).await.unwrap_err();
        assert!(matches!(err, StoreError::LeaseLost));
        assert!(lease.is_lost());
        assert!(matches!(
            fenced
                .documents()
                .atomic_batch(
                    &[],
                    &[DocumentMutation::Put {
                        key: "fenced-doc-2".into(),
                        value: b"value".to_vec(),
                    }],
                )
                .await
                .unwrap_err(),
            StoreError::LeaseLost
        ));
    }

    #[tokio::test]
    async fn lease_keeper_releases_on_shutdown() {
        let store = memory_store();
        let lease = Arc::new(
            DbLease::acquire_at(store.clone(), "one", Duration::from_secs(30), 1_000)
                .await
                .unwrap()
                .unwrap(),
        );
        let shutdown = CancellationToken::new();
        let keeper = LeaseKeeper::start(lease, Duration::from_secs(60), shutdown);
        keeper.stop().await;
        let row = lease_row(&store).await.expect("a released row remains");
        let record: LeaseRecord = serde_json::from_slice(&row).unwrap();
        assert!(record.is_vacant());
    }
}
