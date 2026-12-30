//! Typed SQL table catalog for the engine's data collections.
//!
//! Each `data::*` row model in `acts` owns one `acts_flow_data_<collection>`
//! table with a column per serialized field (plus the implicit `id` primary
//! key and the canonical JSON `value`). The catalog is what the SeaORM
//! migrations create and what the SQL query compiler targets, so queries
//! filter/order/paginate in SQL instead of loading every row into Rust.

use crate::error::{Result, StoreError};
use sea_orm::sea_query::Value;
use serde_json::Value as JsonValue;

pub(crate) const DOCUMENTS_TABLE: &str = "acts_flow_documents";
pub(crate) const COLLECTIONS_TABLE: &str = "acts_flow_data_collections";
pub(crate) const DATA_TABLE_PREFIX: &str = "acts_flow_data_";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColumnKind {
    Text,
    Integer,
    Bool,
    /// JSON text column (arrays/objects serialized as text); not directly
    /// comparable in SQL, so filters/orderings on it use the shared evaluator.
    Json,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ColumnDef {
    pub name: &'static str,
    pub kind: ColumnKind,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TableSchema {
    /// `StoreIden` collection prefix, e.g. `packages`.
    pub prefix: &'static str,
    /// SQL table name, e.g. `acts_flow_data_packages`.
    pub table: &'static str,
    /// Non-key columns, in row-model field order.
    pub columns: &'static [ColumnDef],
    /// Columns filtered/ordered by the row model's indexed fields.
    pub indexes: &'static [&'static str],
}

const fn text(name: &'static str) -> ColumnDef {
    ColumnDef {
        name,
        kind: ColumnKind::Text,
    }
}

const fn integer(name: &'static str) -> ColumnDef {
    ColumnDef {
        name,
        kind: ColumnKind::Integer,
    }
}

const fn boolean(name: &'static str) -> ColumnDef {
    ColumnDef {
        name,
        kind: ColumnKind::Bool,
    }
}

const fn json(name: &'static str) -> ColumnDef {
    ColumnDef {
        name,
        kind: ColumnKind::Json,
    }
}

const fn table(
    prefix: &'static str,
    table: &'static str,
    columns: &'static [ColumnDef],
    indexes: &'static [&'static str],
) -> TableSchema {
    TableSchema {
        prefix,
        table,
        columns,
        indexes,
    }
}

pub(crate) const DATA_TABLES: &[TableSchema] = &[
    table(
        "packages",
        "acts_flow_data_packages",
        &[
            text("name"),
            text("desc"),
            text("icon"),
            text("doc"),
            text("version"),
            text("schema"),
            text("options"),
            text("run_as"),
            text("resources"),
            text("catalog"),
            boolean("built_in"),
            text("content_hash"),
            integer("create_time"),
            integer("update_time"),
            integer("timestamp"),
            integer("v"),
        ],
        &["timestamp", "create_time", "update_time"],
    ),
    table(
        "models",
        "acts_flow_data_models",
        &[
            text("name"),
            text("desc"),
            text("ver"),
            integer("size"),
            integer("create_time"),
            integer("update_time"),
            text("data"),
            text("view"),
            integer("timestamp"),
            integer("v"),
        ],
        &["name", "timestamp", "create_time", "update_time", "ver"],
    ),
    table(
        "procs",
        "acts_flow_data_procs",
        &[
            text("state"),
            text("mid"),
            text("name"),
            integer("start_time"),
            integer("end_time"),
            integer("timestamp"),
            text("model"),
            text("env"),
            text("err"),
            boolean("removable"),
            text("source_revision"),
            integer("v"),
        ],
        &["state", "mid", "timestamp", "start_time", "end_time"],
    ),
    table(
        "tasks",
        "acts_flow_data_tasks",
        &[
            text("pid"),
            text("tid"),
            text("node_data"),
            text("kind"),
            text("prev"),
            json("next"),
            text("parent"),
            text("name"),
            text("state"),
            text("err"),
            integer("start_time"),
            integer("end_time"),
            integer("timestamp"),
            text("source_revision"),
            integer("v"),
        ],
        &["pid", "tid", "state", "timestamp", "start_time", "end_time"],
    ),
    table(
        "vars",
        "acts_flow_data_vars",
        &[
            text("pid"),
            text("tid"),
            text("data"),
            text("sealed"),
            text("source_revision"),
            integer("v"),
        ],
        &["pid", "tid"],
    ),
    table(
        "messages",
        "acts_flow_data_messages",
        &[
            text("tid"),
            text("name"),
            text("state"),
            text("type"),
            text("pid"),
            text("nid"),
            text("mid"),
            text("uses"),
            text("inputs"),
            text("outputs"),
            integer("start_time"),
            integer("end_time"),
            integer("create_time"),
            integer("timestamp"),
            text("owner"),
            text("assignee"),
            text("delegator"),
            integer("rev"),
            text("ref_msg_id"),
            text("rn"),
            integer("v"),
        ],
        &["pid", "tid", "nid", "timestamp"],
    ),
    table(
        "deliveries",
        "acts_flow_data_deliveries",
        &[
            text("msg_id"),
            text("pid"),
            text("tid"),
            text("chan_id"),
            text("chan_pattern"),
            integer("status"),
            integer("retry_times"),
            integer("create_time"),
            integer("update_time"),
            integer("timestamp"),
            text("owner"),
            text("assignee"),
            text("delegator"),
            integer("rev"),
            text("ref_msg_id"),
            integer("v"),
        ],
        &["pid", "tid", "status", "msg_id", "chan_id", "update_time"],
    ),
    table(
        "channels",
        "acts_flow_data_channels",
        &[
            text("subject"),
            text("type"),
            text("state"),
            text("uses"),
            text("rn"),
            text("options"),
            boolean("ack"),
            integer("create_time"),
            integer("update_time"),
            integer("timestamp"),
            integer("v"),
        ],
        &["timestamp", "update_time", "subject"],
    ),
    table(
        "events",
        "acts_flow_data_events",
        &[
            text("name"),
            text("mid"),
            text("ver"),
            text("kind"),
            text("params"),
            text("schedule"),
            integer("last_run"),
            integer("next_run"),
            integer("create_time"),
            integer("timestamp"),
            integer("v"),
        ],
        &["kind", "next_run", "mid"],
    ),
    table(
        "ui_datas",
        "acts_flow_data_ui_datas",
        &[
            text("name"),
            text("desc"),
            text("provider"),
            text("rn"),
            text("data"),
            integer("create_time"),
            integer("update_time"),
            integer("timestamp"),
            integer("v"),
        ],
        &[],
    ),
];

pub(crate) fn table_for_prefix(prefix: &str) -> Option<&'static TableSchema> {
    let table = DATA_TABLES.iter().find(|table| table.prefix == prefix)?;
    debug_assert!(table.table.starts_with(DATA_TABLE_PREFIX));
    Some(table)
}

/// The column kind of a query field: `id` is the implicit text primary key.
pub(crate) fn column_kind(schema: &TableSchema, name: &str) -> Option<ColumnKind> {
    if name == "id" {
        return Some(ColumnKind::Text);
    }
    schema
        .columns
        .iter()
        .find(|column| column.name == name)
        .map(|column| column.kind)
}

/// Bind one JSON field value into its typed SQL value; absent/null fields bind
/// as typed SQL NULL.
pub(crate) fn encode_column(column: &ColumnDef, value: Option<&JsonValue>) -> Result<Value> {
    encode_kind(column.kind, value)
        .map_err(|error| StoreError::Store(format!("column {}: {error}", column.name)))
}

fn encode_kind(kind: ColumnKind, value: Option<&JsonValue>) -> std::result::Result<Value, String> {
    let value = value.filter(|value| !value.is_null());
    match kind {
        ColumnKind::Text => match value {
            None => Ok(Value::String(None)),
            Some(JsonValue::String(text)) => Ok(Value::String(Some(text.clone()))),
            Some(other) => Err(format!("expected a string, got {other}")),
        },
        ColumnKind::Json => match value {
            None => Ok(Value::String(None)),
            Some(value) => serde_json::to_string(value)
                .map(|text| Value::String(Some(text)))
                .map_err(|error| error.to_string()),
        },
        ColumnKind::Integer => match value {
            None => Ok(Value::BigInt(None)),
            Some(JsonValue::Number(number)) => {
                if let Some(value) = number.as_i64() {
                    Ok(Value::BigInt(Some(value)))
                } else if let Some(value) = number.as_u64() {
                    i64::try_from(value)
                        .map(|value| Value::BigInt(Some(value)))
                        .map_err(|_| format!("integer out of i64 range: {value}"))
                } else {
                    Err(format!("expected an integer, got {number}"))
                }
            }
            Some(other) => Err(format!("expected an integer, got {other}")),
        },
        ColumnKind::Bool => match value {
            None => Ok(Value::Bool(None)),
            Some(JsonValue::Bool(value)) => Ok(Value::Bool(Some(*value))),
            Some(other) => Err(format!("expected a boolean, got {other}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acts::data::{
        Channel, Delivery, Event, Message, Model, Package, Proc, Task, TaskVars, UiData,
    };
    use serde_json::json;

    fn keys<T: serde::Serialize>(value: &T) -> Vec<String> {
        let mut keys: Vec<String> = serde_json::to_value(value)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    }

    fn schema_keys(prefix: &str) -> Vec<String> {
        let schema = table_for_prefix(prefix).unwrap();
        let mut keys: Vec<String> = std::iter::once("id")
            .chain(schema.columns.iter().map(|column| column.name))
            .map(str::to_string)
            .collect();
        keys.sort();
        keys
    }

    fn assert_table<T: serde::Serialize>(prefix: &str, value: &T) {
        assert_eq!(schema_keys(prefix), keys(value), "table {prefix} drifted");
    }

    #[test]
    fn catalog_columns_cover_every_data_row_field() {
        assert_table("packages", &Package::default());
        assert_table(
            "models",
            &Model {
                id: String::new(),
                name: String::new(),
                desc: String::new(),
                ver: String::new(),
                size: 0,
                create_time: 0,
                update_time: 0,
                data: String::new(),
                view: None,
                timestamp: 0,
                v: 0,
            },
        );
        assert_table(
            "procs",
            &Proc {
                id: String::new(),
                state: String::new(),
                mid: String::new(),
                name: String::new(),
                start_time: 0,
                end_time: 0,
                timestamp: 0,
                model: String::new(),
                env: String::new(),
                err: None,
                removable: false,
                source_revision: String::new(),
                v: 0,
            },
        );
        assert_table(
            "tasks",
            &Task {
                id: String::new(),
                pid: String::new(),
                tid: String::new(),
                node_data: String::new(),
                kind: String::new(),
                prev: None,
                next: Vec::new(),
                parent: None,
                name: String::new(),
                state: String::new(),
                err: None,
                start_time: 0,
                end_time: 0,
                timestamp: 0,
                source_revision: String::new(),
                v: 0,
            },
        );
        assert_table(
            "vars",
            &TaskVars {
                id: String::new(),
                pid: String::new(),
                tid: String::new(),
                data: String::new(),
                sealed: String::new(),
                source_revision: String::new(),
                v: 0,
            },
        );
        assert_table("messages", &Message::default());
        assert_table("deliveries", &Delivery::default());
        assert_table("channels", &Channel::default());
        assert_table("events", &Event::default());
        assert_table("ui_datas", &UiData::default());
    }

    #[test]
    fn catalog_covers_every_builtin_collection() {
        use acts::StoreIden;
        use strum::IntoEnumIterator;

        for iden in StoreIden::iter() {
            let prefix = iden.as_ref();
            let schema = table_for_prefix(prefix)
                .unwrap_or_else(|| panic!("missing SQL table for collection {prefix}"));
            assert!(schema.table.starts_with(DATA_TABLE_PREFIX));
            assert!(schema.table.ends_with(prefix));
            for index in schema.indexes {
                assert!(
                    schema.columns.iter().any(|column| column.name == *index),
                    "index field {index} missing from {}",
                    schema.table
                );
            }
        }
    }

    #[test]
    fn encode_column_handles_null_and_json() {
        let text = ColumnDef {
            name: "name",
            kind: ColumnKind::Text,
        };
        assert_eq!(
            encode_column(&text, Some(&json!(null))).unwrap(),
            Value::String(None)
        );
        assert_eq!(
            encode_column(&text, Some(&json!("a"))).unwrap(),
            Value::String(Some("a".into()))
        );

        let next = ColumnDef {
            name: "next",
            kind: ColumnKind::Json,
        };
        assert_eq!(
            encode_column(&next, Some(&json!(["a", "b"]))).unwrap(),
            Value::String(Some("[\"a\",\"b\"]".into()))
        );
    }
}
