//! The SQL backend: one SeaORM implementation shared by SQLite and Postgres.
//!
//! Schema:
//! - `acts_flow_documents(key, value)` — the kernel's aggregate document
//!   family, with byte-ordered keys;
//! - `acts_flow_data_<collection>(id, ..., value)` — one typed table per
//!   `acts::data` row model (columns match the row fields, plus the canonical
//!   JSON `value`), so queries filter/order/paginate directly in SQL;
//! - `acts_flow_data_collections(collection, id, value)` — the generic JSON
//!   document table for collections without a typed model (ACL, snap, custom
//!   schemas).
//!
//! Schema creation and upgrades run through SeaORM migrations
//! (`sea-orm-migration`), tracked in `seaql_migrations`. Every mutation
//! (collection writes, collection guards and aggregate-document guards
//! together) is one SeaORM transaction.

pub mod postgres;
pub mod sqlite;

mod migration;
mod schema;
#[path = "query.rs"]
mod sql_query;

use crate::error::{Result, StoreError};
use crate::query::{Filter, Query};
use crate::storage::{
    CollectionSchema, DocumentGuard, DocumentMutation, DocumentStore, DocumentWrite, PageData,
    Storage, StorageUsage, StoreView, WriteGuard, evaluate_find_matching, evaluate_matching_ids,
    evaluate_query, evaluate_query_all, validate_filter,
};
use async_trait::async_trait;
use sea_orm::sea_query::{
    Alias, Expr as SqlExpr, ExprTrait, InsertStatement, OnConflict, Order, Query as SqlQuery, Value,
};
use sea_orm::{
    ConnectionTrait, Database, DatabaseConnection, DbBackend, QueryResult, Statement,
    TransactionTrait,
};
use sea_orm_migration::MigratorTrait;
use serde_json::Value as JsonValue;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

use self::schema::{
    COLLECTIONS_TABLE, DOCUMENTS_TABLE, TableSchema, encode_column, table_for_prefix,
};

/// SQL transactions serialize through this process-wide lock: guard checks and
/// writes stay one atomic unit for concurrent handles in this process, while
/// the cross-process ordering is the database's (and the database lease's).
static SQL_WRITE_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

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

fn sql_text(value: &str) -> SqlExpr {
    SqlExpr::val(text_value(value))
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
        migration::Migrator::up(&db, None).await.map_err(map_err)?;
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
            "SELECT value FROM {DOCUMENTS_TABLE} WHERE key = {}",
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
                "SELECT key, value FROM {DOCUMENTS_TABLE} WHERE key IN ({})",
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
            "SELECT key, value FROM {DOCUMENTS_TABLE} WHERE key LIKE {} ESCAPE '\\'",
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
                            "INSERT INTO {DOCUMENTS_TABLE} (key, value) VALUES ($1, $2) \
                             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value"
                        )
                    } else {
                        format!(
                            "INSERT INTO {DOCUMENTS_TABLE} (key, value) VALUES (?, ?) \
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
                        "DELETE FROM {DOCUMENTS_TABLE} WHERE key = {}",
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

async fn select_typed_one<C: ConnectionTrait>(
    conn: &C,
    table: &TableSchema,
    id: &str,
) -> Result<Option<String>> {
    let mut select = SqlQuery::select();
    select
        .column(Alias::new("value"))
        .from(Alias::new(table.table))
        .and_where(SqlExpr::col(Alias::new("id")).eq(sql_text(id)));
    let row = conn.query_one(&select).await.map_err(map_err)?;
    row.map(|row| row_text(&row, "value")).transpose()
}

async fn select_fallback_one<C: ConnectionTrait>(
    conn: &C,
    collection: &str,
    id: &str,
) -> Result<Option<String>> {
    let mut select = SqlQuery::select();
    select
        .column(Alias::new("value"))
        .from(Alias::new(COLLECTIONS_TABLE))
        .and_where(SqlExpr::col(Alias::new("collection")).eq(sql_text(collection)))
        .and_where(SqlExpr::col(Alias::new("id")).eq(sql_text(id)));
    let row = conn.query_one(&select).await.map_err(map_err)?;
    row.map(|row| row_text(&row, "value")).transpose()
}

async fn select_collection_one<C: ConnectionTrait>(
    conn: &C,
    schema: &CollectionSchema,
    id: &str,
) -> Result<Option<String>> {
    match table_for_prefix(&schema.prefix) {
        Some(table) => select_typed_one(conn, table, id).await,
        None => select_fallback_one(conn, &schema.prefix, id).await,
    }
}

fn decode_row(row: &QueryResult) -> Result<(String, JsonValue)> {
    let id = row_text(row, "id")?;
    let value = row_text(row, "value")?;
    let json: JsonValue = serde_json::from_str(&value).map_err(map_err)?;
    Ok((id, json))
}

fn decode_values(rows: Vec<QueryResult>) -> Result<Vec<JsonValue>> {
    rows.into_iter()
        .map(|row| {
            let value = row_text(&row, "value")?;
            serde_json::from_str(&value).map_err(map_err)
        })
        .collect()
}

async fn select_typed_rows<C: ConnectionTrait>(
    conn: &C,
    table: &TableSchema,
) -> Result<Vec<(String, JsonValue)>> {
    let mut select = SqlQuery::select();
    select
        .columns([Alias::new("id"), Alias::new("value")])
        .from(Alias::new(table.table))
        .order_by_with_nulls(
            Alias::new("id"),
            Order::Asc,
            sea_orm::sea_query::NullOrdering::First,
        );
    let rows = conn.query_all(&select).await.map_err(map_err)?;
    rows.iter().map(decode_row).collect()
}

async fn select_fallback_rows<C: ConnectionTrait>(
    conn: &C,
    collection: &str,
) -> Result<Vec<(String, JsonValue)>> {
    let mut select = SqlQuery::select();
    select
        .columns([Alias::new("id"), Alias::new("value")])
        .from(Alias::new(COLLECTIONS_TABLE))
        .and_where(SqlExpr::col(Alias::new("collection")).eq(sql_text(collection)))
        .order_by_with_nulls(
            Alias::new("id"),
            Order::Asc,
            sea_orm::sea_query::NullOrdering::First,
        );
    let rows = conn.query_all(&select).await.map_err(map_err)?;
    rows.iter().map(decode_row).collect()
}

async fn select_collection_rows<C: ConnectionTrait>(
    conn: &C,
    prefix: &str,
) -> Result<Vec<(String, JsonValue)>> {
    match table_for_prefix(prefix) {
        Some(table) => select_typed_rows(conn, table).await,
        None => select_fallback_rows(conn, prefix).await,
    }
}

fn typed_upsert_statement(
    table: &TableSchema,
    id: &str,
    json: &JsonValue,
    value_text: &str,
) -> Result<InsertStatement> {
    let mut columns: Vec<Alias> = Vec::with_capacity(table.columns.len() + 2);
    let mut values: Vec<SqlExpr> = Vec::with_capacity(table.columns.len() + 2);
    columns.push(Alias::new("id"));
    values.push(sql_text(id));
    for column in table.columns {
        columns.push(Alias::new(column.name));
        values.push(SqlExpr::val(encode_column(column, json.get(column.name))?));
    }
    columns.push(Alias::new("value"));
    values.push(sql_text(value_text));

    let mut updates: Vec<Alias> = table
        .columns
        .iter()
        .map(|column| Alias::new(column.name))
        .collect();
    updates.push(Alias::new("value"));

    let mut insert = SqlQuery::insert();
    insert
        .into_table(Alias::new(table.table))
        .columns(columns)
        .values(values)
        .map_err(map_err)?;
    insert.on_conflict(
        OnConflict::column(Alias::new("id"))
            .update_columns(updates)
            .to_owned(),
    );
    Ok(insert)
}

fn fallback_upsert_statement(
    collection: &str,
    id: &str,
    value_text: &str,
) -> Result<InsertStatement> {
    let mut insert = SqlQuery::insert();
    insert
        .into_table(Alias::new(COLLECTIONS_TABLE))
        .columns([
            Alias::new("collection"),
            Alias::new("id"),
            Alias::new("value"),
        ])
        .values([sql_text(collection), sql_text(id), sql_text(value_text)])
        .map_err(map_err)?;
    insert.on_conflict(
        OnConflict::columns([Alias::new("collection"), Alias::new("id")])
            .update_column(Alias::new("value"))
            .to_owned(),
    );
    Ok(insert)
}

fn typed_delete_statement(table: &TableSchema, id: &str) -> sea_orm::sea_query::DeleteStatement {
    let mut delete = SqlQuery::delete();
    delete
        .from_table(Alias::new(table.table))
        .and_where(SqlExpr::col(Alias::new("id")).eq(sql_text(id)));
    delete
}

fn fallback_delete_statement(collection: &str, id: &str) -> sea_orm::sea_query::DeleteStatement {
    let mut delete = SqlQuery::delete();
    delete
        .from_table(Alias::new(COLLECTIONS_TABLE))
        .and_where(SqlExpr::col(Alias::new("collection")).eq(sql_text(collection)))
        .and_where(SqlExpr::col(Alias::new("id")).eq(sql_text(id)));
    delete
}

async fn count_rows<C: ConnectionTrait>(
    conn: &C,
    table: &str,
    condition: Option<&sea_orm::sea_query::Condition>,
) -> Result<usize> {
    let mut select = SqlQuery::select();
    select
        .expr_as(SqlExpr::col(Alias::new("id")).count(), Alias::new("count"))
        .from(Alias::new(table));
    if let Some(condition) = condition {
        select.cond_where(condition.clone());
    }
    let row = conn.query_one(&select).await.map_err(map_err)?;
    let count = row
        .map(|row| row.try_get::<i64>("", "count"))
        .transpose()
        .map_err(map_err)?
        .unwrap_or(0);
    Ok(std::cmp::max(count, 0) as usize)
}

async fn select_values<C: ConnectionTrait>(
    conn: &C,
    table: &TableSchema,
    condition: Option<&sea_orm::sea_query::Condition>,
    order_by: Option<&[crate::query::OrderBy]>,
    limit_offset: Option<(usize, usize)>,
) -> Result<Option<Vec<JsonValue>>> {
    let mut select = SqlQuery::select();
    select
        .column(Alias::new("value"))
        .from(Alias::new(table.table));
    if let Some(condition) = condition {
        select.cond_where(condition.clone());
    }
    if let Some(order_by) = order_by
        && !sql_query::apply_order(&mut select, table, order_by)
    {
        return Ok(None);
    }
    if let Some((limit, offset)) = limit_offset {
        select.limit(limit as u64).offset(offset as u64);
    }
    let rows = conn.query_all(&select).await.map_err(map_err)?;
    Ok(Some(decode_values(rows)?))
}

async fn query_typed<C: ConnectionTrait>(
    conn: &C,
    table: &TableSchema,
    query: &Query,
) -> Result<Option<PageData<JsonValue>>> {
    let condition = match query.filter.as_ref() {
        Some(filter) => match sql_query::compile_filter(table, filter) {
            Some(condition) => Some(condition),
            None => return Ok(None),
        },
        None => None,
    };
    let Some(rows) = select_values(
        conn,
        table,
        condition.as_ref(),
        Some(&query.order_by),
        Some((query.limit, query.offset)),
    )
    .await?
    else {
        return Ok(None);
    };
    let count = count_rows(conn, table.table, condition.as_ref()).await?;
    Ok(Some(PageData {
        count,
        page_num: query.offset / query.limit + 1,
        page_count: count.div_ceil(query.limit),
        page_size: query.limit,
        rows,
    }))
}

async fn query_all_typed<C: ConnectionTrait>(
    conn: &C,
    table: &TableSchema,
    query: &Query,
) -> Result<Option<Vec<JsonValue>>> {
    let condition = match query.filter.as_ref() {
        Some(filter) => match sql_query::compile_filter(table, filter) {
            Some(condition) => Some(condition),
            None => return Ok(None),
        },
        None => None,
    };
    select_values(conn, table, condition.as_ref(), Some(&query.order_by), None).await
}

async fn matching_ids_typed<C: ConnectionTrait>(
    conn: &C,
    table: &TableSchema,
    filter: Option<&Filter>,
) -> Result<Option<Vec<String>>> {
    let condition = match filter {
        Some(filter) => match sql_query::compile_filter(table, filter) {
            Some(condition) => Some(condition),
            None => return Ok(None),
        },
        None => None,
    };
    let mut select = SqlQuery::select();
    select
        .column(Alias::new("id"))
        .from(Alias::new(table.table))
        .order_by_with_nulls(
            Alias::new("id"),
            Order::Asc,
            sea_orm::sea_query::NullOrdering::First,
        );
    if let Some(condition) = &condition {
        select.cond_where(condition.clone());
    }
    let rows = conn.query_all(&select).await.map_err(map_err)?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        ids.push(row_text(&row, "id")?);
    }
    Ok(Some(ids))
}

async fn find_matching_typed<C: ConnectionTrait>(
    conn: &C,
    table: &TableSchema,
    query: &Query,
    pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
) -> Result<Option<Option<JsonValue>>> {
    let condition = match query.filter.as_ref() {
        Some(filter) => match sql_query::compile_filter(table, filter) {
            Some(condition) => Some(condition),
            None => return Ok(None),
        },
        None => None,
    };
    let mut select = SqlQuery::select();
    select
        .column(Alias::new("value"))
        .from(Alias::new(table.table))
        .order_by_with_nulls(
            Alias::new("id"),
            Order::Asc,
            sea_orm::sea_query::NullOrdering::First,
        );
    if let Some(condition) = condition {
        select.cond_where(condition);
    }
    let rows = conn.query_all(&select).await.map_err(map_err)?;
    for json in decode_values(rows)? {
        if pred(&json)? {
            return Ok(Some(Some(json)));
        }
    }
    Ok(Some(None))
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
        used_bytes: Some(std::cmp::max(used, 0) as u64),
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
            let stored = select_collection_one(&tx, &guard.schema, &guard.id).await?;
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
                    let statement = match table_for_prefix(&write.schema.prefix) {
                        Some(table) => typed_upsert_statement(table, &write.id, json, &text)?,
                        None => fallback_upsert_statement(&write.schema.prefix, &write.id, &text)?,
                    };
                    tx.execute(&statement).await.map_err(map_err)?;
                }
                None => {
                    let statement = match table_for_prefix(&write.schema.prefix) {
                        Some(table) => typed_delete_statement(table, &write.id),
                        None => fallback_delete_statement(&write.schema.prefix, &write.id),
                    };
                    tx.execute(&statement).await.map_err(map_err)?;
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
        let Some(text) = select_collection_one(self.db(), schema, id).await? else {
            return Ok(None);
        };
        let json: JsonValue = serde_json::from_str(&text).map_err(map_err)?;
        Ok(Some((json, text.into_bytes())))
    }

    async fn query(&self, schema: &CollectionSchema, query: &Query) -> Result<PageData<JsonValue>> {
        if query.limit == 0 {
            return Err(StoreError::Store(
                "query limit must be greater than 0".to_string(),
            ));
        }
        validate_filter(query.filter.as_ref())?;
        if let Some(table) = table_for_prefix(&schema.prefix)
            && let Some(page) = query_typed(self.db(), table, query).await?
        {
            return Ok(page);
        }
        let docs = select_collection_rows(self.db(), &schema.prefix).await?;
        evaluate_query(&docs, query)
    }

    async fn query_all(&self, schema: &CollectionSchema, query: &Query) -> Result<Vec<JsonValue>> {
        validate_filter(query.filter.as_ref())?;
        if let Some(table) = table_for_prefix(&schema.prefix)
            && let Some(rows) = query_all_typed(self.db(), table, query).await?
        {
            return Ok(rows);
        }
        let docs = select_collection_rows(self.db(), &schema.prefix).await?;
        evaluate_query_all(&docs, query)
    }

    async fn matching_ids(
        &self,
        schema: &CollectionSchema,
        filter: Option<&Filter>,
    ) -> Result<Vec<String>> {
        validate_filter(filter)?;
        if let Some(table) = table_for_prefix(&schema.prefix)
            && let Some(ids) = matching_ids_typed(self.db(), table, filter).await?
        {
            return Ok(ids);
        }
        let docs = select_collection_rows(self.db(), &schema.prefix).await?;
        evaluate_matching_ids(&docs, filter)
    }

    async fn find_matching(
        &self,
        schema: &CollectionSchema,
        query: &Query,
        pred: &(dyn for<'a> Fn(&'a JsonValue) -> Result<bool> + Sync),
    ) -> Result<Option<JsonValue>> {
        validate_filter(query.filter.as_ref())?;
        if let Some(table) = table_for_prefix(&schema.prefix)
            && let Some(found) = find_matching_typed(self.db(), table, query, pred).await?
        {
            return Ok(found);
        }
        let docs = select_collection_rows(self.db(), &schema.prefix).await?;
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
        let table = match table_for_prefix(&schema.prefix) {
            Some(table) => count_rows(self.db(), table.table, None).await?,
            None => {
                let mut select = SqlQuery::select();
                select
                    .expr_as(SqlExpr::col(Alias::new("id")).count(), Alias::new("count"))
                    .from(Alias::new(COLLECTIONS_TABLE))
                    .and_where(SqlExpr::col(Alias::new("collection")).eq(sql_text(&schema.prefix)));
                let row = self.db().query_one(&select).await.map_err(map_err)?;
                let count = row
                    .map(|row| row.try_get::<i64>("", "count"))
                    .transpose()
                    .map_err(map_err)?
                    .unwrap_or(0);
                std::cmp::max(count, 0) as usize
            }
        };
        Ok(table)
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
