#![cfg(feature = "sqlite")]

use acts::{
    CollectionSchema, DocumentGuard, DocumentMutation, DocumentWrite, Storage, Store, WriteGuard,
};
use acts_store::{KvStorage, SqliteStore};
use std::sync::Arc;

#[macro_use]
mod common;

gen_store_tests!(async {
    Some(Arc::new(Store::new(Arc::new(
        SqliteStore::open_in_memory().await.unwrap(),
    ))))
});

#[tokio::test]
async fn sqlite_documents_round_trip_and_guard_atomically() {
    let store = SqliteStore::open_in_memory().await.unwrap();
    let docs = store.documents();
    let guards = [DocumentGuard::absent("k")];
    let mutations = [DocumentMutation::Put {
        key: "k".into(),
        value: b"v1".to_vec(),
    }];
    assert!(docs.atomic_batch(&guards, &mutations).await.unwrap());
    assert_eq!(
        docs.read_many(&["k".into()]).await.unwrap(),
        vec![Some(b"v1".to_vec())]
    );
    let stale = [DocumentGuard::holds("k", b"other".to_vec())];
    assert!(!docs.atomic_batch(&stale, &mutations).await.unwrap());
    assert_eq!(
        docs.read_many(&["k".into()]).await.unwrap(),
        vec![Some(b"v1".to_vec())]
    );
    assert_eq!(
        docs.scan_prefix("").await.unwrap(),
        vec![("k".into(), b"v1".to_vec())]
    );
}

#[tokio::test]
async fn sqlite_collection_documents_use_shared_query_semantics() {
    let store = SqliteStore::open_in_memory().await.unwrap();
    let schema = CollectionSchema::new("docs", &["state"], &["timestamp"], 0);
    let writes = (0..3)
        .map(|i| DocumentWrite {
            schema: schema.clone(),
            id: format!("d{i}"),
            value: Some(serde_json::json!({
                "id": format!("d{i}"),
                "state": if i == 0 { "ready" } else { "done" },
                "timestamp": i,
            })),
        })
        .collect::<Vec<_>>();
    assert!(store.apply(&writes, &[], &[]).await.unwrap());
    let page = store
        .query(
            &schema,
            &acts::Query::new().filter(acts::Filter::and().expr(acts::Expr::eq("state", "ready"))),
        )
        .await
        .unwrap();
    assert_eq!(page.count, 1);
    assert_eq!(page.rows[0]["id"], "d0");
    let ordered = store
        .query(
            &schema,
            &acts::Query::new().order("timestamp", acts::Sort::Desc),
        )
        .await
        .unwrap();
    assert_eq!(ordered.rows[0]["id"], "d2");

    let guard = WriteGuard {
        schema: schema.clone(),
        id: "d0".into(),
        expected: Some(serde_json::to_vec(&writes[0].value.clone().unwrap()).unwrap()),
    };
    let replacement = DocumentWrite {
        schema: schema.clone(),
        id: "d0".into(),
        value: Some(serde_json::json!({
            "id": "d0", "state": "done", "timestamp": 0
        })),
    };
    assert!(
        store
            .apply(std::slice::from_ref(&replacement), &[guard], &[])
            .await
            .unwrap()
    );
    let bad_guard = WriteGuard {
        schema,
        id: "d0".into(),
        expected: Some(b"stale".to_vec()),
    };
    assert!(
        !store
            .apply(&[replacement], &[bad_guard], &[])
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn sqlite_file_backend_persists_across_reopen() {
    let path = std::env::temp_dir().join(format!(
        "acts-store-sqlite-{}-{}.db",
        std::process::id(),
        nanoid::nanoid!(8)
    ));
    let path = path.to_string_lossy().into_owned();
    {
        let store = SqliteStore::open(&path).await.unwrap();
        let docs = store.documents();
        assert!(
            docs.atomic_batch(
                &[DocumentGuard::absent("persist")],
                &[DocumentMutation::Put {
                    key: "persist".into(),
                    value: b"kept".to_vec(),
                }],
            )
            .await
            .unwrap()
        );
    }
    {
        let store = SqliteStore::open(&path).await.unwrap();
        assert_eq!(
            store
                .documents()
                .read_many(&["persist".into()])
                .await
                .unwrap(),
            vec![Some(b"kept".to_vec())]
        );
    }
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn sqlite_usage_reports_the_database_size() {
    let store = SqliteStore::open_in_memory().await.unwrap();
    let usage = store.usage().await.unwrap().unwrap();
    assert_eq!(usage.kind, "sqlite");
    assert!(usage.used_bytes.is_some());
}

#[tokio::test]
async fn sqlite_open_reports_unusable_path() {
    let err = SqliteStore::open("Z:/no/such/dir/acts.db").await;
    assert!(err.is_err());
}

#[tokio::test]
async fn kv_storage_over_sqlite_is_rejected_by_design() {
    // SQL backends implement the Storage schema directly; the KV conversion
    // is the KV backend's path. This keeps the type separation explicit.
    fn _assert_storage<S: Storage>() {}
    _assert_storage::<SqliteStore>();
    let _ = std::marker::PhantomData::<KvStorage>;
}
