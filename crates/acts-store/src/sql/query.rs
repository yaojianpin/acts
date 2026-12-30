//! Translate the shared query model to SQL over the typed data tables.
//!
//! Returns `None` when a filter/order cannot be represented with the exact
//! shared semantics (a JSON column, a mixed-type comparison, a field absent
//! from the catalog); callers fall back to evaluating the stored JSON rows in
//! Rust, so every query remains semantically identical to the KV/memory
//! backends.

use super::schema::{ColumnKind, TableSchema, column_kind};
use crate::query::{Expr, ExprOp, Filter, FilterExpr, FilterType, OrderBy, Sort};
use sea_orm::sea_query::{
    Alias, Condition, Expr as SqlExpr, ExprTrait, LikeExpr, NullOrdering, Order, SelectStatement,
    Value,
};
use serde_json::Value as JsonValue;

const FALSE_SQL: &str = "1 = 0";

pub(crate) fn compile_filter(schema: &TableSchema, filter: &Filter) -> Option<Condition> {
    compile_filter_node(schema, filter)
}

fn compile_filter_node(schema: &TableSchema, filter: &Filter) -> Option<Condition> {
    if filter.exprs.is_empty() {
        return Some(false_condition());
    }
    let mut condition = match filter.r#type {
        FilterType::And => Condition::all(),
        FilterType::Or => Condition::any(),
    };
    for item in &filter.exprs {
        let inner = match item {
            FilterExpr::Expr(expr) => compile_expr(schema, expr)?,
            FilterExpr::Filter(inner) => compile_filter_node(schema, inner)?,
        };
        condition = condition.add(inner);
    }
    Some(condition)
}

fn false_condition() -> Condition {
    Condition::all().add(SqlExpr::cust(FALSE_SQL))
}

fn compile_expr(schema: &TableSchema, expr: &Expr) -> Option<Condition> {
    let kind = column_kind(schema, &expr.key)?;
    if kind == ColumnKind::Json {
        return None;
    }
    let column = || SqlExpr::col(Alias::new(expr.key.as_str()));
    match expr.op {
        ExprOp::EQ => compile_eq(kind, column(), &expr.value),
        ExprOp::NE => compile_ne(kind, column(), &expr.value),
        ExprOp::LT | ExprOp::LE | ExprOp::GT | ExprOp::GE => {
            compile_range_op(kind, column(), &expr.op, &expr.value)
        }
        ExprOp::Match => compile_match(kind, column(), &expr.value),
        ExprOp::Between => compile_between(kind, column(), &expr.value),
        ExprOp::In => compile_in(kind, column(), &expr.value),
    }
}

fn int_literal(number: &serde_json::Number) -> Option<i64> {
    if let Some(value) = number.as_i64() {
        Some(value)
    } else {
        number.as_u64().and_then(|value| i64::try_from(value).ok())
    }
}

fn compile_eq(kind: ColumnKind, column: SqlExpr, value: &JsonValue) -> Option<Condition> {
    let expr = match kind {
        ColumnKind::Text => match value {
            JsonValue::Null => column.is_null(),
            JsonValue::String(text) => column.eq(SqlExpr::val(Value::String(Some(text.clone())))),
            _ => SqlExpr::cust(FALSE_SQL),
        },
        ColumnKind::Integer => match value {
            JsonValue::Null => column.is_null(),
            JsonValue::Number(number) => {
                let value = int_literal(number)?;
                column.eq(SqlExpr::val(Value::BigInt(Some(value))))
            }
            _ => SqlExpr::cust(FALSE_SQL),
        },
        ColumnKind::Bool => match value {
            JsonValue::Null => column.is_null(),
            JsonValue::Bool(value) => column.eq(SqlExpr::val(Value::Bool(Some(*value)))),
            _ => SqlExpr::cust(FALSE_SQL),
        },
        ColumnKind::Json => return None,
    };
    Some(expr.into())
}

fn compile_ne(kind: ColumnKind, column: SqlExpr, value: &JsonValue) -> Option<Condition> {
    match kind {
        ColumnKind::Text => match value {
            JsonValue::Null => Some(column.is_not_null().into()),
            JsonValue::String(text) => Some(
                Condition::any()
                    .add(column.clone().is_null())
                    .add(column.ne(SqlExpr::val(Value::String(Some(text.clone()))))),
            ),
            _ => None,
        },
        ColumnKind::Integer => match value {
            JsonValue::Null => Some(column.is_not_null().into()),
            JsonValue::Number(number) => {
                let value = int_literal(number)?;
                Some(
                    Condition::any()
                        .add(column.clone().is_null())
                        .add(column.ne(SqlExpr::val(Value::BigInt(Some(value))))),
                )
            }
            _ => None,
        },
        ColumnKind::Bool => match value {
            JsonValue::Null => Some(column.is_not_null().into()),
            JsonValue::Bool(value) => Some(
                Condition::any()
                    .add(column.clone().is_null())
                    .add(column.ne(SqlExpr::val(Value::Bool(Some(*value))))),
            ),
            _ => None,
        },
        ColumnKind::Json => None,
    }
}

fn compile_range_op(
    kind: ColumnKind,
    column: SqlExpr,
    op: &ExprOp,
    value: &JsonValue,
) -> Option<Condition> {
    let JsonValue::Number(number) = value else {
        // The shared evaluator compares ordered ops only when both sides are
        // JSON numbers; a non-number never matches any column kind.
        return Some(false_condition());
    };
    if kind != ColumnKind::Integer {
        // Text/boolean columns hold non-numbers, so ordered comparison is
        // always false under the shared evaluator.
        return Some(false_condition());
    }
    let value = int_literal(number)?;
    let right = SqlExpr::val(Value::BigInt(Some(value)));
    let expr = match op {
        ExprOp::LT => column.lt(right),
        ExprOp::LE => column.lte(right),
        ExprOp::GT => column.gt(right),
        ExprOp::GE => column.gte(right),
        _ => unreachable!("range op caller passes LT/LE/GT/GE"),
    };
    Some(expr.into())
}

fn compile_match(kind: ColumnKind, column: SqlExpr, value: &JsonValue) -> Option<Condition> {
    let haystack = match kind {
        ColumnKind::Text => column.clone(),
        ColumnKind::Integer => column.clone().cast_as("text"),
        ColumnKind::Bool | ColumnKind::Json => return None,
    };
    let needle = match value {
        JsonValue::String(text) => text.clone(),
        other => other.to_string(),
    };
    let pattern = like_pattern(&needle);
    let mut condition = Condition::any().add(haystack.like(LikeExpr::new(pattern).escape('\\')));
    // The shared evaluator stringifies a stored null as "null".
    if "null".contains(&needle) {
        condition = condition.add(column.is_null());
    }
    Some(condition)
}

fn like_pattern(needle: &str) -> String {
    let mut pattern = String::with_capacity(needle.len() + 2);
    pattern.push('%');
    for ch in needle.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

fn compile_between(kind: ColumnKind, column: SqlExpr, value: &JsonValue) -> Option<Condition> {
    let bounds = value.as_array()?;
    if bounds.len() < 2 {
        return None;
    }
    if kind != ColumnKind::Integer {
        return None;
    }
    let (JsonValue::Number(lower), JsonValue::Number(upper)) = (&bounds[0], &bounds[1]) else {
        return None;
    };
    let lower = int_literal(lower)?;
    let upper = int_literal(upper)?;
    Some(
        column
            .between(
                SqlExpr::val(Value::BigInt(Some(lower))),
                SqlExpr::val(Value::BigInt(Some(upper))),
            )
            .into(),
    )
}

fn compile_in(kind: ColumnKind, column: SqlExpr, value: &JsonValue) -> Option<Condition> {
    let values = value.as_array()?;
    if values.is_empty() {
        return None;
    }
    let mut condition = Condition::any();
    let mut matched = false;
    let mut has_null = false;
    let mut sql_values: Vec<SqlExpr> = Vec::new();
    for value in values {
        match (kind, value) {
            (_, JsonValue::Null) => has_null = true,
            (ColumnKind::Text, JsonValue::String(text)) => {
                sql_values.push(SqlExpr::val(Value::String(Some(text.clone()))));
            }
            (ColumnKind::Integer, JsonValue::Number(number)) => {
                let value = int_literal(number)?;
                sql_values.push(SqlExpr::val(Value::BigInt(Some(value))));
            }
            (ColumnKind::Bool, JsonValue::Bool(value)) => {
                sql_values.push(SqlExpr::val(Value::Bool(Some(*value))));
            }
            // A JSON value of a different type never compares equal to this
            // column's type.
            (ColumnKind::Text, _) | (ColumnKind::Integer, _) | (ColumnKind::Bool, _) => {}
            (ColumnKind::Json, _) => return None,
        }
    }
    if !sql_values.is_empty() {
        condition = condition.add(column.clone().is_in(sql_values));
        matched = true;
    }
    if has_null {
        condition = condition.add(column.is_null());
        matched = true;
    }
    if matched {
        Some(condition)
    } else {
        Some(false_condition())
    }
}

/// Apply `ORDER BY` matching the shared evaluator: nulls first on ascending,
/// last on descending, and an `id ASC` tiebreaker (the evaluator starts from
/// an id-sorted row list and uses a stable sort). Returns `false` when a
/// field cannot be ordered directly in SQL.
pub(crate) fn apply_order(
    select: &mut SelectStatement,
    schema: &TableSchema,
    order_by: &[OrderBy],
) -> bool {
    for order in order_by {
        let Some(kind) = column_kind(schema, &order.field) else {
            return false;
        };
        if kind == ColumnKind::Json {
            return false;
        }
        let (direction, nulls) = match order.order {
            Sort::Asc => (Order::Asc, NullOrdering::First),
            Sort::Desc => (Order::Desc, NullOrdering::Last),
        };
        select.order_by_with_nulls(Alias::new(order.field.as_str()), direction, nulls);
    }
    select.order_by_with_nulls(Alias::new("id"), Order::Asc, NullOrdering::First);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::{Filter, Query, Sort};
    use sea_orm::sea_query::{PostgresQueryBuilder, SqliteQueryBuilder};

    fn schema() -> &'static TableSchema {
        super::super::schema::table_for_prefix("models").unwrap()
    }

    #[test]
    fn compiles_filters_to_sql() {
        let filter = Filter::and()
            .expr(Expr::eq("name", "a"))
            .expr(Expr::ne("size", 3))
            .push(
                Filter::or()
                    .expr(Expr::eq("name", "x"))
                    .expr(Expr::eq("ver", "y")),
            );
        let condition = compile_filter(schema(), &filter).unwrap();
        let query = sea_orm::sea_query::Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("acts_flow_data_models"))
            .cond_where(condition)
            .to_owned();
        let sqlite = query.to_string(SqliteQueryBuilder);
        assert!(sqlite.contains(r#""name" = 'a'"#), "{sqlite}");
        assert!(sqlite.contains(r#""size" <> 3"#), "{sqlite}");
        assert!(sqlite.contains(" OR "), "{sqlite}");
        let postgres = query.to_string(PostgresQueryBuilder);
        assert!(postgres.contains(r#""name" = 'a'"#), "{postgres}");
    }

    #[test]
    fn orders_with_shared_null_semantics() {
        let mut query = sea_orm::sea_query::Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("acts_flow_data_models"))
            .to_owned();
        let order = Query::new().order("timestamp", Sort::Asc);
        assert!(apply_order(&mut query, schema(), &order.order_by));
        let sqlite = query.to_string(SqliteQueryBuilder);
        assert!(
            sqlite.contains(r#"ORDER BY "timestamp" ASC NULLS FIRST, "id" ASC"#),
            "{sqlite}"
        );

        let mut query = sea_orm::sea_query::Query::select()
            .column(Alias::new("id"))
            .from(Alias::new("acts_flow_data_models"))
            .to_owned();
        let order = Query::new().order("timestamp", Sort::Desc);
        assert!(apply_order(&mut query, schema(), &order.order_by));
        let sqlite = query.to_string(SqliteQueryBuilder);
        assert!(
            sqlite.contains(r#"ORDER BY "timestamp" DESC NULLS LAST, "id" ASC"#),
            "{sqlite}"
        );
    }

    #[test]
    fn unknown_or_json_fields_fall_back() {
        assert!(compile_filter(schema(), &Filter::and().expr(Expr::eq("nope", 1))).is_none());
        let tasks = super::super::schema::table_for_prefix("tasks").unwrap();
        assert!(compile_filter(tasks, &Filter::and().expr(Expr::eq("next", "[]"))).is_none());
    }
}
