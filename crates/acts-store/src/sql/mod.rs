//! The SQL backend: one SeaORM implementation shared by SQLite and Postgres.
//!
//! Two tables carry the storage schema:
//! - `acts_kernel_documents(key, value)` — the kernel's aggregate document
//!   family, with byte-ordered keys;
//! - `acts_collection_documents(collection, id, value)` — the JSON documents
//!   of every collection. Queries evaluate the shared query model over the
//!   collection's documents inside this backend.
//!
//! Every mutation (collection writes, collection guards and aggregate-document
//! guards together) is one SeaORM transaction/statement run.

pub mod postgres;
pub mod sqlite;

use crate::error::{Result, StoreError};
use crate::query::{Filter, Query};
use crate::storage::{
    CollectionSchema, DocumentGuard, DocumentMutation, DocumentStore, DocumentWrite, PageData,
    Storage, StorageUsage, StoreView, WriteGuard, evaluate_find_matching, evaluate_matching_ids,
    evaluate_query, evaluate_query_all,
};
use async_trait::async_trait;
use sea_orm::sea_query::Value;
use sea_orm::{
    ConnectionTrait, Database, DatabaseConnection, DbBackend, QueryResult, Statement,
    TransactionTrait,
};
use serde_json::Value as JsonValue;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

/// SQL transactions serialize through this process-wide lock: guard checks and
/// writes stay one atomic unit for concurrent handles in this process, while
/// the cross-process ordering is the database's (and the database lease's).
static SQL_WRITE_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

const KERNEL_TABLE: &str = "acts_kernel_documents";
const COLLECTION_TABLE: &str = "acts_collection_documents";

fn map_err(error: impl std::fmt::Display) -> StoreError {
    StoreError::Store(error.to_string())
}

fn placeholders(backend: DbBackend, count: usize, start: usize) -> String {
    if backend == DbBackend::Postgres {
        (start..start + count)
            .map(|n| format!("${n}"))
            .collect::<Vec<_>>()
            .join(",")
    } else {
        std::iter::repeat_n("?", count)
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn placeholder(backend: DbBackend, index: usize) -> String {
    if backend == DbBackend::Postgres {
        format!("${index}")
    } else {
        "?".to_string()
    }
}

fn like_pattern(prefix: &str) -> String {
    let mut pattern = String::with_capacity(prefix.len() + 1);
    for ch in prefix.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

fn text_value(value: &str) -> Value {
    Value::String(Some(value.to_string()))
}

fn bytes_value(value: &[u8]) -> Value {
    Value::Bytes(Some(value.to_vec()))
}

fn row_text(row: &QueryResult, column: &str) -> Result<String> {
    row.try_get::<String>("", column).map_err(map_err)
}

fn row_bytes(row: &QueryResult, column: &str) -> Result<Vec<u8>> {
    row.try_get::<Vec<u8>>("", column).map_err(map_err)
}

struct SqlInner {
    db: DatabaseConnection,
    backend: DbBackend,
}

impl SqlInner {
    async fn open(url: &str, max_connections: u32) -> Result<Self> {
        let mut options = sea_orm::ConnectOptions::new(url.to_string());
        options.max_connections(max_connections);
        if max_connections == 1 {
            options.min_connections(1);
        }
        options.connect_timeout(Duration::from_secs(30));
        let db = Database::connect(options).await.map_err(map_err)?;
        let backend = db.get_database_backend();
        if backend == DbBackend::Sqlite {
            db.execute_unprepared("PRAGMA busy_timeout = 5000")
                .await
                .map_err(map_err)?;
            db.execute_unprepared("PRAGMA case_sensitive_like = ON")
                .await
                .map_err(map_err)?;
            db.execute_unprepared("PRAGMA journal_mode = WAL")
                .await
                .map_err(map_err)?;
        }
        let key_collation = if backend == DbBackend::Postgres {
            " COLLATE \"C\""
        } else {
            ""
        };
        let blob_type = if backend == DbBackend::Postgres {
            "BYTEA"
        } else {
            "BLOB"
        };
        db.execute_unprepared(&format!(
            "CREATE TABLE IF NOT EXISTS {KERNEL_TABLE} (
                key TEXT{key_collation} PRIMARY KEY,
                value {blob_type} NOT NULL
            )"
        ))
        .await
        .map_err(map_err)?;
        db.execute_unprepared(&format!(
            "CREATE TABLE IF NOT EXISTS {COLLECTION_TABLE} (
                collection TEXT NOT NULL,
                id TEXT NOT NULL,
                value TEXT NOT NULL,
                PRIMARY KEY (collection, id)
            )"
        ))
        .await
        .map_err(map_err)?;
        Ok(Self { db, backend })
    }

    fn docs(&self) -> SqlDocuments {
        SqlDocuments {
            inner: Arc::new(SqlInnerRef {
                db: self.db.clone(),
                backend: self.backend,
            }),
        }
    }

    async fn select_kernel_one<C: ConnectionTrait>(
        conn: &C,
        backend: DbBackend,
        key: &str,
    ) -> Result<Option<Vec<u8>>> {
        let sql = format!(
            "SELECT value FROM {KERNEL_TABLE} WHERE key = {}",
            placeholder(backend, 1)
        );
        let stmt = Statement::from_sql_and_values(backend, sql, vec![text_value(key)]);
        let row = conn.query_one_raw(stmt).await.map_err(map_err)?;
        row.map(|row| row_bytes(&row, "value")).transpose()
    }

    async fn select_kernel_many<C: ConnectionTrait>(
        conn: &C,
        backend: DbBackend,
        keys: &[String],
    ) -> Result<Vec<Option<Vec<u8>>>> {
        let mut values = Vec::with_capacity(keys.len());
        for chunk in keys.chunks(500) {
            let sql = format!(
                "SELECT key, value FROM {KERNEL_TABLE} WHERE key IN ({})",
                placeholders(backend, chunk.len(), 1)
            );
            let binds: Vec<Value> = chunk.iter().map(|key| text_value(key)).collect();
            let stmt = Statement::from_sql_and_values(backend, sql, binds);
            let rows = conn.query_all_raw(stmt).await.map_err(map_err)?;
            let mut by_key = std::collections::HashMap::new();
            for row in rows {
                let key = row_text(&row, "key")?;
                let value = row_bytes(&row, "value")?;
                by_key.insert(key, value);
            }
            values.extend(chunk.iter().map(|key| by_key.remove(key)));
        }
        Ok(values)
    }

    async fn scan_kernel<C: ConnectionTrait>(
        conn: &C,
        backend: DbBackend,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let mut sql = format!(
            "SELECT key, value FROM {KERNEL_TABLE} WHERE key LIKE {} ESCAPE '\\'",
            placeholder(backend, 1)
        );
        let mut binds = vec![text_value(&like_pattern(prefix))];
        if let Some(lower) = lower {
            sql.push_str(&format!(
                " AND key >= {}",
                placeholder(backend, binds.len() + 1)
            ));
            binds.push(text_value(lower));
        }
        if let Some(upper) = upper {
            sql.push_str(&format!(
                " AND key < {}",
                placeholder(backend, binds.len() + 1)
            ));
            binds.push(text_value(upper));
        }
        sql.push_str(" ORDER BY key ASC");
        let stmt = Statement::from_sql_and_values(backend, sql, binds);
        let rows = conn.query_all_raw(stmt).await.map_err(map_err)?;
        let mut entries = Vec::with_capacity(rows.len());
        for row in rows {
            let key = row_text(&row, "key")?;
            let value = row_bytes(&row, "value")?;
            entries.push((key, value));
        }
        Ok(entries)
    }

    async fn collection_rows<C: ConnectionTrait>(
        conn: &C,
        backend: DbBackend,
        prefix: &str,
    ) -> Result<Vec<(String, JsonValue)>> {
        let sql = format!(
            "SELECT id, value FROM {COLLECTION_TABLE} WHERE collection = {} ORDER BY id ASC",
            placeholder(backend, 1)
        );
        let stmt = Statement::from_sql_and_values(backend, sql, vec![text_value(prefix)]);
        let rows = conn.query_all_raw(stmt).await.map_err(map_err)?;
        let mut docs = Vec::with_capacity(rows.len());
        for row in rows {
            let id = row_text(&row, "id")?;
            let value = row_text(&row, "value")?;
            let json: JsonValue = serde_json::from_str(&value).map_err(map_err)?;
            docs.push((id, json));
        }
        Ok(docs)
    }

    async fn collection_one<C: ConnectionTrait>(
        conn: &C,
        backend: DbBackend,
        prefix: &str,
        id: &str,
    ) -> Result<Option<String>> {
        let sql = format!(
            "SELECT value FROM {COLLECTION_TABLE} WHERE collection = {} AND id = {}",
            placeholder(backend, 1),
            placeholder(backend, 2)
        );
        let stmt =
            Statement::from_sql_and_values(backend, sql, vec![text_value(prefix), text_value(id)]);
        let row = conn.query_one_raw(stmt).await.map_err(map_err)?;
        row.map(|row| row_text(&row, "value")).transpose()
    }
}

struct SqlInnerRef {
    db: DatabaseConnection,
    backend: DbBackend,
}

#[derive(Clone)]
struct SqlDocuments {
    inner: Arc<SqlInnerRef>,
}

#[async_trait]
impl DocumentStore for SqlDocuments {
    async fn read_many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        SqlInner::select_kernel_many(&self.inner.db, self.inner.backend, keys).await
    }

    async fn scan_prefix(&self, prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
        SqlInner::scan_kernel(&self.inner.db, self.inner.backend, prefix, None, None).await
    }

    async fn scan_range(
        &self,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        SqlInner::scan_kernel(&self.inner.db, self.inner.backend, prefix, lower, upper).await
    }

    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        let tx = self.inner.db.begin().await.map_err(map_err)?;
        let values = SqlInner::select_kernel_many(&tx, self.inner.backend, keys).await?;
        tx.commit().await.map_err(map_err)?;
        Ok(values)
    }

    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<StoreView> {
        let tx = self.inner.db.begin().await.map_err(map_err)?;
        let values = SqlInner::select_kernel_many(&tx, self.inner.backend, keys).await?;
        let entries = SqlInner::scan_kernel(&tx, self.inner.backend, prefix, None, None).await?;
        tx.commit().await.map_err(map_err)?;
        Ok(StoreView { values, entries })
    }

    async fn atomic_batch(
        &self,
        guards: &[DocumentGuard],
        mutations: &[DocumentMutation],
    ) -> Result<bool> {
        let _write_guard = SQL_WRITE_LOCK.lock().await;
        let tx = self.inner.db.begin().await.map_err(map_err)?;
        let backend = self.inner.backend;
        for guard in guards {
            let stored = SqlInner::select_kernel_one(&tx, backend, &guard.key).await?;
            if !guard.matches(stored.as_deref()) {
                tx.rollback().await.map_err(map_err)?;
                return Ok(false);
            }
        }
        for mutation in mutations {
            match mutation {
                DocumentMutation::Put { key, value } => {
                    let sql = if backend == DbBackend::Postgres {
                        format!(
                            "INSERT INTO {KERNEL_TABLE} (key, value) VALUES ($1, $2) \
                             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value"
                        )
                    } else {
                        format!(
                            "INSERT INTO {KERNEL_TABLE} (key, value) VALUES (?, ?) \
                             ON CONFLICT (key) DO UPDATE SET value = excluded.value"
                        )
                    };
                    let stmt = Statement::from_sql_and_values(
                        backend,
                        sql,
                        vec![text_value(key), bytes_value(value)],
                    );
                    tx.execute_raw(stmt).await.map_err(map_err)?;
                }
                DocumentMutation::Delete { key } => {
                    let sql = format!(
                        "DELETE FROM {KERNEL_TABLE} WHERE key = {}",
                        placeholder(backend, 1)
                    );
                    let stmt = Statement::from_sql_and_values(backend, sql, vec![text_value(key)]);
                    tx.execute_raw(stmt).await.map_err(map_err)?;
                }
            }
        }
        tx.commit().await.map_err(map_err)?;
        Ok(true)
    }
}

async fn sql_usage(db: &DatabaseConnection, backend: DbBackend) -> Result<Option<StorageUsage>> {
    let (kind, sql) = if backend == DbBackend::Postgres {
        (
            "postgres",
            "SELECT pg_database_size(current_database()) AS bytes",
        )
    } else {
        (
            "sqlite",
            "SELECT (SELECT page_count FROM pragma_page_count()) * \
             (SELECT page_size FROM pragma_page_size()) AS bytes",
        )
    };
    let stmt = Statement::from_string(backend, sql);
    let row = db.query_one_raw(stmt).await.map_err(map_err)?;
    let used = row
        .map(|row| row.try_get::<i64>("", "bytes"))
        .transpose()
        .map_err(map_err)?
        .unwrap_or(0);
    Ok(Some(StorageUsage {
        kind: kind.to_string(),
        used_bytes: Some(used.max(0) as u64),
    }))
}

/// The shared SeaORM-backed storage surface.
pub(crate) struct SqlStore {
    inner: Arc<SqlInner>,
}

impl SqlStore {
    async fn open(url: &str, max_connections: u32) -> Result<Self> {
        Ok(Self {
            inner: Arc::new(SqlInner::open(url, max_connections).await?),
        })
    }

    fn db(&self) -> &DatabaseConnection {
        &self.inner.db
    }

    fn backend(&self) -> DbBackend {
        self.inner.backend
    }

    fn documents_handle(&self) -> SqlDocuments {
        self.inner.docs()
    }

    async fn apply(
        &self,
        writes: &[DocumentWrite],
        guards: &[WriteGuard],
        doc_guards: &[DocumentGuard],
    ) -> Result<bool> {
        let _write_guard = SQL_WRITE_LOCK.lock().await;
        let backend = self.backend();
        let tx = self.db().begin().await.map_err(map_err)?;
        for guard in doc_guards {
            let stored = SqlInner::select_kernel_one(&tx, backend, &guard.key).await?;
            if !guard.matches(stored.as_deref()) {
                tx.rollback().await.map_err(map_err)?;
                return Ok(false);
            }
        }
        for guard in guards {
            let stored =
                SqlInner::collection_one(&tx, backend, &guard.schema.prefix, &guard.id).await?;
            let matches = match (&guard.expected, &stored) {
                (None, None) => true,
                (Some(expected), Some(stored)) => expected.as_slice() == stored.as_bytes(),
                _ => false,
            };
            if !matches {
                tx.rollback().await.map_err(map_err)?;
                return Ok(false);
            }
        }
        for write in writes {
            match &write.value {
                Some(json) => {
                    let text = serde_json::to_string(json).map_err(map_err)?;
                    let sql = if backend == DbBackend::Postgres {
                        format!(
                            "INSERT INTO {COLLECTION_TABLE} (collection, id, value) VALUES ($1, $2, $3) \
                             ON CONFLICT (collection, id) DO UPDATE SET value = EXCLUDED.value"
                        )
                    } else {
                        format!(
                            "INSERT INTO {COLLECTION_TABLE} (collection, id, value) VALUES (?, ?, ?) \
                             ON CONFLICT (collection, id) DO UPDATE SET value = excluded.value"
                        )
                    };
                    let stmt = Statement::from_sql_and_values(
                        backend,
                        sql,
                        vec![
                            text_value(&write.schema.prefix),
                            text_value(&write.id),
                            text_value(&text),
                        ],
                    );
                    tx.execute_raw(stmt).await.map_err(map_err)?;
                }
                None => {
                    let sql = format!(
                        "DELETE FROM {COLLECTION_TABLE} WHERE collection = {} AND id = {}",
                        placeholder(backend, 1),
                        placeholder(backend, 2)
                    );
                    let stmt = Statement::from_sql_and_values(
                        backend,
                        sql,
                        vec![text_value(&write.schema.prefix), text_value(&write.id)],
                    );
                    tx.execute_raw(stmt).await.map_err(map_err)?;
                }
            }
        }
        tx.commit().await.map_err(map_err)?;
        Ok(true)
    }
}

#[async_trait]
impl Storage for SqlStore {
    fn documents(&self) -> Arc<dyn DocumentStore> {
        Arc::new(self.documents_handle())
    }

    async fn fetch(
        &self,
        schema: &CollectionSchema,
        id: &str,
    ) -> Result<Option<(JsonValue, Vec<u8>)>> {
        let Some(text) =
            SqlInner::collection_one(self.db(), self.backend(), &schema.prefix, id).await?
        else {
            return Ok(None);
        };
        let json: JsonValue = serde_json::from_str(&text).map_err(map_err)?;
        Ok(Some((json, text.into_bytes())))
    }

    async fn query(&self, schema: &CollectionSchema, query: &Query) -> Result<PageData<JsonValue>> {
        let docs = SqlInner::collection_rows(self.db(), self.backend(), &schema.prefix).await?;
        evaluate_query(&docs, query)
    }

    async fn query_all(&self, schema: &CollectionSchema, query: &Query) -> Result<Vec<JsonValue>> {
        let docs = SqlInner::collection_rows(self.db(), self.backend(), &schema.prefix).await?;
        evaluate_query_all(&docs, query)
    }

    async fn matching_ids(
        &self,
        schema: &CollectionSchema,
        filter: Option<&Filter>,
    ) -> Result<Vec<String>> {
        let docs = SqlInner::collection_rows(self.db(), self.backend(), &schema.prefix).await?;
        evaluate_matching_ids(&docs, filter)
    }

    async fn find_matching(
        &self,
        schema: &CollectionSchema,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
    ) -> Result<Option<JsonValue>> {
        let docs = SqlInner::collection_rows(self.db(), self.backend(), &schema.prefix).await?;
        evaluate_find_matching(&docs, query, pred)
    }

    async fn apply(
        &self,
        writes: &[DocumentWrite],
        guards: &[WriteGuard],
        doc_guards: &[DocumentGuard],
    ) -> Result<bool> {
        SqlStore::apply(self, writes, guards, doc_guards).await
    }

    async fn rebuild_index(&self, schema: &CollectionSchema) -> Result<usize> {
        let docs = SqlInner::collection_rows(self.db(), self.backend(), &schema.prefix).await?;
        Ok(docs.len())
    }

    async fn usage(&self) -> Result<Option<StorageUsage>> {
        sql_usage(self.db(), self.backend()).await
    }
}

#[async_trait]
impl DocumentStore for SqlStore {
    async fn read_many(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.documents_handle().read_many(keys).await
    }

    async fn scan_prefix(&self, prefix: &str) -> Result<Vec<(String, Vec<u8>)>> {
        self.documents_handle().scan_prefix(prefix).await
    }

    async fn scan_range(
        &self,
        prefix: &str,
        lower: Option<&str>,
        upper: Option<&str>,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        self.documents_handle()
            .scan_range(prefix, lower, upper)
            .await
    }

    async fn read_stable(&self, keys: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.documents_handle().read_stable(keys).await
    }

    async fn read_view(&self, keys: &[String], prefix: &str) -> Result<StoreView> {
        self.documents_handle().read_view(keys, prefix).await
    }

    async fn atomic_batch(
        &self,
        guards: &[DocumentGuard],
        mutations: &[DocumentMutation],
    ) -> Result<bool> {
        self.documents_handle()
            .atomic_batch(guards, mutations)
            .await
    }
}

pub(crate) fn sqlite_url(path: &str) -> (String, bool) {
    if path == ":memory:" {
        return ("sqlite::memory:".to_string(), true);
    }
    if path.starts_with("sqlite:") {
        return (path.to_string(), false);
    }
    let normalized = path.replace('\\', "/");
    (format!("sqlite://{normalized}?mode=rwc"), false)
}
