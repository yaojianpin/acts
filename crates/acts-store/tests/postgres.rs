#![cfg(feature = "postgres")]

use acts::{CollectionSchema, DocumentGuard, DocumentMutation, DocumentWrite, Storage, Store};
use acts_store::PostgresStore;
use std::sync::Arc;
use std::time::Duration;

#[macro_use]
mod common;

const URL: &str = "postgres://postgres:yao@localhost:5433/tests";

gen_store_tests!(async {
    let store = tokio::time::timeout(Duration::from_secs(3), PostgresStore::open(URL))
        .await
        .ok()?
        .ok()?;
    Some(Arc::new(Store::new(Arc::new(store))))
});

#[tokio::test]
async fn postgres_documents_and_collection_round_trip() {
    let Ok(store) = PostgresStore::open(URL).await else {
        eprintln!("postgres unreachable; skipping");
        return;
    };
    let docs = store.documents();
    let key = format!("kernel/test/{}", nanoid::nanoid!(8));
    assert!(
        docs.atomic_batch(
            &[DocumentGuard::absent(&key)],
            &[DocumentMutation::Put {
                key: key.clone(),
                value: b"pg".to_vec(),
            }],
        )
        .await
        .unwrap()
    );
    assert_eq!(
        docs.read_many(std::slice::from_ref(&key)).await.unwrap(),
        vec![Some(b"pg".to_vec())]
    );
    assert!(
        !docs
            .atomic_batch(
                &[DocumentGuard::holds(&key, b"wrong".to_vec())],
                &[DocumentMutation::Delete { key: key.clone() }],
            )
            .await
            .unwrap()
    );

    let schema = CollectionSchema::new("pg_docs", &["state"], &[], 0);
    let id = format!("d{}", nanoid::nanoid!(8));
    let write = DocumentWrite {
        schema: schema.clone(),
        id: id.clone(),
        value: Some(serde_json::json!({ "id": id, "state": "ready" })),
    };
    assert!(store.apply(&[write], &[], &[]).await.unwrap());
    let fetched = store.fetch(&schema, &id).await.unwrap().unwrap();
    assert_eq!(fetched.0["state"], "ready");
}

#[tokio::test]
async fn postgres_usage_reports_the_database_size() {
    let Ok(store) = PostgresStore::open(URL).await else {
        eprintln!("postgres unreachable; skipping");
        return;
    };
    let usage = store.usage().await.unwrap().unwrap();
    assert_eq!(usage.kind, "postgres");
    assert!(usage.used_bytes.is_some());
}

#[tokio::test]
async fn postgres_open_reports_connection_failure() {
    let err = PostgresStore::open("postgres://postgres:yao@127.0.0.1:1/tests").await;
    assert!(err.is_err());
}
