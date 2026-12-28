use crate::error::Result;
use crate::kv::{KvStore, ScanOperation, ScanOptions, StoreBatchOp, StoreGuard};
use crate::storage::{StorageUsage, StoreView};
use parking_lot::RwLock;
use std::collections::BTreeMap;

/// Apply every op of a batch to `data`.
fn apply_ops(data: &mut BTreeMap<String, Vec<u8>>, ops: &[StoreBatchOp]) {
    for op in ops {
        match op {
            StoreBatchOp::Put { key, value } => {
                data.insert(key.clone(), value.clone());
            }
            StoreBatchOp::Delete { key } => {
                data.remove(key.as_str());
            }
        }
    }
}

#[derive(Debug)]
pub struct KvMemoryStore {
    data: RwLock<BTreeMap<String, Vec<u8>>>,
}

impl KvMemoryStore {
    pub fn new() -> Self {
        Self {
            data: RwLock::new(BTreeMap::new()),
        }
    }
}

impl Default for KvMemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Return true if `k` matches the scan operation given `key` and `prefix`.
fn key_matches(k: &str, key: &str, prefix: &str, op: &ScanOperation) -> bool {
    if !k.starts_with(prefix) {
        return false;
    }
    match op {
        ScanOperation::Eq => k.starts_with(key),
        ScanOperation::Ne => !k.starts_with(key),
        ScanOperation::In { values } => values.iter().any(|v| k.starts_with(v.as_str())),
        ScanOperation::Range { lower, upper } => {
            if let Some(l) = lower
                && k < l.as_str()
            {
                return false;
            }
            if let Some(u) = upper
                && k >= u.as_str()
            {
                return false;
            }
            true
        }
    }
}

#[async_trait::async_trait]
impl KvStore for KvMemoryStore {
    async fn one(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.data.read().get(key).cloned())
    }

    /// The bytes this store holds: every key's and value's own length. There
    /// is no other medium — the map is the footprint, and `BTreeMap` overhead
    /// is ignored as unmeasurable noise.
    async fn usage(&self) -> Result<Option<StorageUsage>> {
        let bytes: usize = self
            .data
            .read()
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum();
        Ok(Some(StorageUsage {
            kind: "memory".to_string(),
            used_bytes: Some(bytes as u64),
        }))
    }

    async fn put(&self, key: &str, value: Vec<u8>) -> Result<()> {
        self.data.write().insert(key.to_string(), value);
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<()> {
        self.data.write().remove(key);
        Ok(())
    }

    /// One read lock for the whole key set: no batch can land between two
    /// values of the answer, so the sample is already one committed version.
    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        let data = self.data.read();
        Ok(keys.iter().map(|key| data.get(key).cloned()).collect())
    }

    /// One read lock covers the key set and the prefix walk, so the two parts
    /// of the view are the same committed version without sampling twice.
    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<StoreView> {
        let data = self.data.read();
        let values = keys.iter().map(|key| data.get(key).cloned()).collect();
        let entries = data
            .range(prefix.to_string()..)
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Ok(StoreView { values, entries })
    }

    /// One write lock for the whole batch: concurrent readers can never
    /// observe a partially applied batch, and a guarded batch reads its guards
    /// under the same lock, so no other mutation can interleave.
    async fn batch(&self, ops: &[StoreBatchOp], guards: &[StoreGuard]) -> Result<bool> {
        if ops.is_empty() && guards.is_empty() {
            return Ok(true);
        }
        let mut data = self.data.write();
        for guard in guards {
            if !guard.matches(data.get(&guard.key).map(Vec::as_slice)) {
                return Ok(false);
            }
        }
        apply_ops(&mut data, ops);
        Ok(true)
    }

    async fn scan_prefix(&self, key: &str, options: ScanOptions) -> Result<Vec<(String, Vec<u8>)>> {
        let ScanOptions {
            is_rev,
            op,
            ref prefix,
        } = options;
        let map = self.data.read();

        // Start as close as possible to the matching keys. Eq is a full
        // value-key prefix and Range carries an inclusive lower bound, so both
        // provide a BTreeMap range start.
        let start = match &op {
            ScanOperation::Eq if key.starts_with(prefix.as_str()) => key.to_string(),
            ScanOperation::Range {
                lower: Some(lower), ..
            } if lower.starts_with(prefix.as_str()) => lower.clone(),
            _ => prefix.clone(),
        };
        // Guard against invalid direct caller bounds; collection bounds are
        // always ordered.
        let entries = if let ScanOperation::Range {
            lower: Some(lower),
            upper: Some(upper),
        } = &op
            && lower >= upper
        {
            Vec::new()
        } else {
            map.range(start..)
                .take_while(|(k, _)| {
                    if !k.starts_with(prefix.as_str()) {
                        return false;
                    }
                    match &op {
                        ScanOperation::Range {
                            upper: Some(upper), ..
                        } => k.as_str() < upper.as_str(),
                        _ => true,
                    }
                })
                .filter(|(k, _)| key_matches(k, key, prefix, &op))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };
        let mut entries = entries;
        if is_rev {
            entries.reverse();
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn scan(
        store: &KvMemoryStore,
        key: &str,
        op: ScanOperation,
        prefix: &str,
    ) -> Vec<String> {
        store
            .scan_prefix(key, ScanOptions::new(op, prefix.to_string(), false))
            .await
            .unwrap()
            .into_iter()
            .map(|(key, _)| key)
            .collect()
    }

    #[tokio::test]
    async fn eq_scans_only_the_value_group() {
        let store = KvMemoryStore::new();
        for id in ["1", "2", "3"] {
            store
                .put(&format!("tasks-pid-a-{id}"), vec![])
                .await
                .unwrap();
        }
        store.put("tasks-pid-b-1", vec![]).await.unwrap();

        let keys = scan(&store, "tasks-pid-a-", ScanOperation::Eq, "tasks-pid-").await;
        assert_eq!(keys, ["tasks-pid-a-1", "tasks-pid-a-2", "tasks-pid-a-3"]);
    }

    /// `usage` is the map's own footprint: every key's and value's length,
    /// kind `memory` — the number the status action reports.
    #[tokio::test]
    async fn usage_reports_the_held_bytes() {
        let store = KvMemoryStore::new();
        let usage = store.usage().await.unwrap().unwrap();
        assert_eq!(usage.kind, "memory");
        assert_eq!(usage.used_bytes, Some(0));

        store.put("k1", vec![b'x'; 10]).await.unwrap();
        store.put("key-number-2", vec![b'y'; 5]).await.unwrap();
        store.delete("k1").await.unwrap();

        let usage = store.usage().await.unwrap().unwrap();
        // "key-number-2" (12) + 5 value bytes; the deleted row is gone.
        assert_eq!(usage.used_bytes, Some(17));
    }

    #[test]
    fn key_matches_covers_every_operation_and_bound() {
        // Prefix mismatch is rejected before the operation is examined.
        assert!(!key_matches(
            "other-1",
            "tasks-",
            "tasks-",
            &ScanOperation::Eq
        ));

        assert!(key_matches(
            "tasks-a-1",
            "tasks-a-",
            "tasks-",
            &ScanOperation::Eq
        ));
        assert!(key_matches(
            "tasks-b-1",
            "tasks-a-",
            "tasks-",
            &ScanOperation::Ne
        ));
        assert!(key_matches(
            "tasks-b-1",
            "",
            "tasks-",
            &ScanOperation::In {
                values: vec!["tasks-a-".to_string(), "tasks-b-".to_string()]
            }
        ));

        let op = ScanOperation::Range {
            lower: Some("tasks-n-5".to_string()),
            upper: Some("tasks-n-9".to_string()),
        };
        assert!(!key_matches("tasks-n-4", "", "tasks-n-", &op));
        assert!(key_matches("tasks-n-5", "", "tasks-n-", &op));
        // The upper bound is exclusive; a key at it is filtered even if the
        // caller's scan loop let it through.
        assert!(!key_matches("tasks-n-9", "", "tasks-n-", &op));
        assert!(!key_matches("tasks-n-10", "", "tasks-n-", &op));
    }

    #[tokio::test]
    async fn default_store_is_empty_and_batches_apply_atomically() {
        use crate::kv::StoreGuard;

        let store = KvMemoryStore::default();
        assert!(store.one("missing").await.unwrap().is_none());

        // An empty batch is a no-op success.
        assert!(store.batch(&[], &[]).await.unwrap());

        // A failed guard applies nothing.
        store.put("k", b"old".to_vec()).await.unwrap();
        let applied = store
            .batch(
                &[StoreBatchOp::Put {
                    key: "k".to_string(),
                    value: b"new".to_vec(),
                }],
                &[StoreGuard::holds("k", b"other".to_vec())],
            )
            .await
            .unwrap();
        assert!(!applied);
        assert_eq!(store.one("k").await.unwrap(), Some(b"old".to_vec()));

        // A matching guard applies the put and the delete together.
        let applied = store
            .batch(
                &[
                    StoreBatchOp::Put {
                        key: "k2".to_string(),
                        value: b"v".to_vec(),
                    },
                    StoreBatchOp::Delete {
                        key: "k".to_string(),
                    },
                ],
                &[StoreGuard::holds("k", b"old".to_vec())],
            )
            .await
            .unwrap();
        assert!(applied);
        assert!(store.one("k").await.unwrap().is_none());
        assert_eq!(store.one("k2").await.unwrap(), Some(b"v".to_vec()));
    }

    #[tokio::test]
    async fn range_starts_at_lower_and_stops_at_upper() {
        let store = KvMemoryStore::new();
        for id in ["1", "2", "3", "4"] {
            store.put(&format!("tasks-n-{id}"), vec![]).await.unwrap();
        }

        let keys = scan(
            &store,
            "tasks-n-",
            ScanOperation::Range {
                lower: Some("tasks-n-2".to_string()),
                upper: Some("tasks-n-4".to_string()),
            },
            "tasks-n-",
        )
        .await;
        assert_eq!(keys, ["tasks-n-2", "tasks-n-3"]);
    }
}
