use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use std::cmp::Ordering;
use std::str::FromStr;

use crate::StoreError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Query {
    pub offset: usize,
    pub limit: usize,
    pub filter: Option<Filter>,
    #[serde(rename = "order_by")]
    pub order_by: Vec<OrderBy>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OrderBy {
    pub field: String,
    pub order: Sort,
}

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
pub enum Sort {
    #[serde(rename = "asc")]
    Asc,
    #[serde(rename = "desc")]
    Desc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterType {
    #[serde(rename = "and")]
    And,
    #[serde(rename = "or")]
    Or,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    #[serde(rename = "type")]
    pub r#type: FilterType,
    pub exprs: Vec<FilterExpr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilterExpr {
    Filter(Filter),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Expr {
    pub key: String,
    pub value: JsonValue,
    pub op: ExprOp,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExprOp {
    /// equal
    EQ,

    /// not equal
    NE,

    /// less than
    LT,

    /// less and equal
    LE,

    /// greater then
    GT,

    /// greater and equal
    GE,

    /// match the input
    #[serde(rename = "match")]
    Match,

    /// value is between two values (inclusive), `value` is a JSON array `[from, to]`
    Between,

    /// value is in a set, `value` is a JSON array `[v1, v2, ...]`
    #[serde(rename = "in")]
    In,
}

impl Expr {
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn value(&self) -> &JsonValue {
        &self.value
    }

    pub fn eq<T: Serialize>(key: &str, v: T) -> Self {
        Self {
            op: ExprOp::EQ,
            key: key.to_string(),
            value: json!(v),
        }
    }

    pub fn ne<T: Serialize>(key: &str, v: T) -> Self {
        Self {
            op: ExprOp::NE,
            key: key.to_string(),
            value: json!(v),
        }
    }

    pub fn gt<T: Serialize>(key: &str, v: T) -> Self {
        Self {
            op: ExprOp::GT,
            key: key.to_string(),
            value: json!(v),
        }
    }

    pub fn lt<T: Serialize>(key: &str, v: T) -> Self {
        Self {
            op: ExprOp::LT,
            key: key.to_string(),
            value: json!(v),
        }
    }

    pub fn le<T: Serialize>(key: &str, v: T) -> Self {
        Self {
            op: ExprOp::LE,
            key: key.to_string(),
            value: json!(v),
        }
    }

    pub fn ge<T: Serialize>(key: &str, v: T) -> Self {
        Self {
            op: ExprOp::GE,
            key: key.to_string(),
            value: json!(v),
        }
    }

    pub fn matches(key: &str, v: &str) -> Self {
        Self {
            op: ExprOp::Match,
            key: key.to_string(),
            value: json!(v),
        }
    }

    pub fn between<T: Serialize, U: Serialize>(key: &str, from: T, to: U) -> Self {
        Self {
            op: ExprOp::Between,
            key: key.to_string(),
            value: json!([from, to]),
        }
    }

    pub fn r#in<T: Serialize>(key: &str, values: Vec<T>) -> Self {
        Self {
            op: ExprOp::In,
            key: key.to_string(),
            value: json!(values),
        }
    }
}

impl Filter {
    pub fn expr(mut self, expr: Expr) -> Self {
        self.exprs.push(FilterExpr::Expr(expr));
        self
    }

    pub fn push(mut self, filter: Filter) -> Self {
        self.exprs.push(FilterExpr::Filter(filter));
        self
    }

    pub fn and() -> Filter {
        Filter {
            r#type: FilterType::And,
            exprs: Vec::new(),
        }
    }
    pub fn or() -> Filter {
        Filter {
            r#type: FilterType::Or,
            exprs: Vec::new(),
        }
    }
}

impl Default for Query {
    fn default() -> Self {
        Self::new()
    }
}

impl Query {
    pub fn new() -> Self {
        Query {
            offset: 0,
            // A page size, not a completeness bound: `query` answers at most
            // this many rows, so a caller that must see every match
            // (recovery, cleanup, reconciliation) reads through
            // `KvCollection::query_all` instead of relying on this being
            // large enough.
            limit: 100000,
            order_by: Vec::new(),
            filter: None,
        }
    }

    pub fn filter(mut self, filter: Filter) -> Self {
        self.filter = Some(filter);

        self
    }

    pub fn offset(mut self, offset: usize) -> Self {
        self.offset = offset;

        self
    }

    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;

        self
    }

    pub fn order(mut self, field: &str, order: Sort) -> Self {
        self.order_by.push(OrderBy {
            field: field.to_string(),
            order,
        });

        self
    }

    pub fn get_order_by(&self) -> &Vec<OrderBy> {
        &self.order_by
    }
}

impl FromStr for OrderBy {
    type Err = serde_json::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(field) = s.strip_prefix('+') {
            Ok(OrderBy {
                field: field.to_string(),
                order: Sort::Asc,
            })
        } else if let Some(field) = s.strip_prefix('-') {
            Ok(OrderBy {
                field: field.to_string(),
                order: Sort::Desc,
            })
        } else {
            Ok(OrderBy {
                field: s.to_string(),
                order: Sort::Asc,
            })
        }
    }
}

impl TryFrom<JsonValue> for Query {
    type Error = StoreError;
    fn try_from(value: JsonValue) -> Result<Self, Self::Error> {
        serde_json::from_value(value).map_err(|err| StoreError::Convert(err.to_string()))
    }
}

impl TryFrom<Query> for JsonValue {
    type Error = StoreError;
    fn try_from(value: Query) -> Result<Self, Self::Error> {
        serde_json::to_value(value).map_err(|err| StoreError::Convert(err.to_string()))
    }
}

impl Expr {
    pub fn op(&self, l: &JsonValue, r: &JsonValue) -> bool {
        match &self.op {
            ExprOp::EQ => l == r,
            ExprOp::NE => l != r,
            ExprOp::LT => {
                if let (JsonValue::Number(v1), JsonValue::Number(v2)) = (l, r) {
                    return cmp_order_numbers(v1, v2) == Ordering::Less;
                }
                false
            }
            ExprOp::LE => {
                if let (JsonValue::Number(v1), JsonValue::Number(v2)) = (l, r) {
                    return cmp_order_numbers(v1, v2) != Ordering::Greater;
                }
                false
            }
            ExprOp::GT => {
                if let (JsonValue::Number(v1), JsonValue::Number(v2)) = (l, r) {
                    return cmp_order_numbers(v1, v2) == Ordering::Greater;
                }
                false
            }
            ExprOp::GE => {
                if let (JsonValue::Number(v1), JsonValue::Number(v2)) = (l, r) {
                    return cmp_order_numbers(v1, v2) != Ordering::Less;
                }
                false
            }
            ExprOp::Match => {
                let l_str: String = match l {
                    JsonValue::String(v) => v.clone(),
                    other => other.to_string(),
                };
                let r_str: String = match r {
                    JsonValue::String(v) => v.clone(),
                    other => other.to_string(),
                };
                l_str.contains(&r_str)
            }
            ExprOp::Between => {
                let arr = match r.as_array() {
                    Some(a) if a.len() >= 2 => a,
                    _ => return false,
                };
                cmp_json_val(l, &arr[0]) != Ordering::Less
                    && cmp_json_val(l, &arr[1]) != Ordering::Greater
            }
            ExprOp::In => {
                let arr = match r.as_array() {
                    Some(a) => a,
                    None => return false,
                };
                arr.iter().any(|v| cmp_json_val(l, v) == Ordering::Equal)
            }
        }
    }
}

pub(crate) fn cmp_json_val(a: &JsonValue, b: &JsonValue) -> Ordering {
    if let (JsonValue::Number(na), JsonValue::Number(nb)) = (a, b) {
        cmp_order_numbers(na, nb)
    } else {
        a.to_string().cmp(&b.to_string())
    }
}

pub(crate) fn cmp_order_docs(a: &JsonValue, b: &JsonValue, order_by: &[OrderBy]) -> Ordering {
    let mut ret = Ordering::Equal;
    for ob in order_by {
        let av = a.get(&ob.field).filter(|v| !v.is_null());
        let bv = b.get(&ob.field).filter(|v| !v.is_null());
        let mut cmp = match (av, bv) {
            (Some(av), Some(bv)) => cmp_order_values(av, bv),
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => Ordering::Equal,
        };
        if ob.order == Sort::Desc {
            cmp = cmp.reverse();
        }
        ret = ret.then(cmp);
    }
    ret
}

fn cmp_order_values(a: &JsonValue, b: &JsonValue) -> Ordering {
    match (a, b) {
        (JsonValue::Number(na), JsonValue::Number(nb)) => cmp_order_numbers(na, nb),
        _ => a.to_string().cmp(&b.to_string()),
    }
}

pub(crate) fn cmp_order_numbers(a: &serde_json::Number, b: &serde_json::Number) -> Ordering {
    if let (Some(x), Some(y)) = (a.as_i64(), b.as_i64()) {
        return x.cmp(&y);
    }
    if let (Some(x), Some(y)) = (a.as_u64(), b.as_u64()) {
        return x.cmp(&y);
    }
    if let (Some(x), Some(y)) = (a.as_i64(), b.as_u64()) {
        return if x < 0 {
            Ordering::Less
        } else {
            (x as u64).cmp(&y)
        };
    }
    if let (Some(x), Some(y)) = (a.as_u64(), b.as_i64()) {
        return if y < 0 {
            Ordering::Greater
        } else {
            x.cmp(&(y as u64))
        };
    }
    let fa = a.as_f64().unwrap_or_default();
    let fb = b.as_f64().unwrap_or_default();
    fa.partial_cmp(&fb).unwrap_or(Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use super::{Expr, ExprOp, OrderBy, Sort};
    use serde_json::json;

    #[test]
    fn store_query_expr_eq_null() {
        let expr = Expr::eq("a", json!(null));
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(null));
        assert_eq!(expr.op, ExprOp::EQ);
    }

    #[test]
    fn store_query_expr_ne_null() {
        let expr = Expr::ne("a", json!(null));
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(null));
        assert_eq!(expr.op, ExprOp::NE);
    }

    #[test]
    fn store_query_expr_eq_str() {
        let expr = Expr::eq("a", "abc");
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!("abc"));
        assert_eq!(expr.op, ExprOp::EQ);
    }

    #[test]
    fn store_query_expr_ne_str() {
        let expr = Expr::ne("a", "abc");
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!("abc"));
        assert_eq!(expr.op, ExprOp::NE);
    }

    #[test]
    fn store_query_expr_eq_num() {
        let expr = Expr::eq("a", 5);
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(5));
        assert_eq!(expr.op, ExprOp::EQ);
    }

    #[test]
    fn store_query_expr_ne_num() {
        let expr = Expr::ne("a", 5);
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(5));
        assert_eq!(expr.op, ExprOp::NE);
    }

    #[test]
    fn store_query_expr_lt_num() {
        let expr = Expr::lt("a", 5);
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(5));
        assert_eq!(expr.op, ExprOp::LT);
    }

    #[test]
    fn store_query_expr_le_num() {
        let expr = Expr::le("a", 5);
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(5));
        assert_eq!(expr.op, ExprOp::LE);
    }

    #[test]
    fn store_query_expr_gt_num() {
        let expr = Expr::gt("a", 5);
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(5));
        assert_eq!(expr.op, ExprOp::GT);
    }

    #[test]
    fn store_query_expr_ge_num() {
        let expr = Expr::ge("a", 5);
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.value(), &json!(5));
        assert_eq!(expr.op, ExprOp::GE);
    }

    #[test]
    fn store_query_expr_matches() {
        let expr = Expr::matches("a", "abc");
        assert_eq!(expr.key(), "a");
        assert_eq!(expr.op, ExprOp::Match);
        assert_eq!(expr.value(), &json!("abc"));
    }

    #[test]
    fn store_query_order_by_default() {
        let ob: OrderBy = "field1".parse().unwrap();
        assert_eq!(ob.field, "field1");
        assert_eq!(ob.order, Sort::Asc);
    }

    #[test]
    fn store_query_order_by_asc() {
        let ob: OrderBy = "+field1".parse().unwrap();
        assert_eq!(ob.field, "field1");
        assert_eq!(ob.order, Sort::Asc);
    }

    #[test]
    fn store_query_order_by_desc() {
        let ob: OrderBy = "-field1".parse().unwrap();
        assert_eq!(ob.field, "field1");
        assert_eq!(ob.order, Sort::Desc);
    }

    // ========== Between / In factory method tests ==========

    #[test]
    fn store_query_expr_between_numbers() {
        let expr = Expr::between("timestamp", 100, 200);
        assert_eq!(expr.key(), "timestamp");
        assert_eq!(expr.op, ExprOp::Between);
        assert_eq!(expr.value(), &json!([100, 200]));
    }

    #[test]
    fn store_query_expr_between_strings() {
        let expr = Expr::between("name", "alpha", "omega");
        assert_eq!(expr.key(), "name");
        assert_eq!(expr.op, ExprOp::Between);
        assert_eq!(expr.value(), &json!(["alpha", "omega"]));
    }

    #[test]
    fn store_query_expr_between_mixed_types() {
        // Between supports heterogeneous types via JSON
        let expr = Expr::between("field", 10, "z");
        assert_eq!(expr.key(), "field");
        assert_eq!(expr.op, ExprOp::Between);
        assert_eq!(expr.value(), &json!([10, "z"]));
    }

    #[test]
    fn store_query_expr_in_numbers() {
        let expr = Expr::r#in("status", vec![0, 1, 2]);
        assert_eq!(expr.key(), "status");
        assert_eq!(expr.op, ExprOp::In);
        assert_eq!(expr.value(), &json!([0, 1, 2]));
    }

    #[test]
    fn store_query_expr_in_strings() {
        let expr = Expr::r#in("state", vec!["running", "completed"]);
        assert_eq!(expr.key(), "state");
        assert_eq!(expr.op, ExprOp::In);
        assert_eq!(expr.value(), &json!(["running", "completed"]));
    }

    #[test]
    fn store_query_expr_in_empty() {
        let expr: Expr = Expr::r#in("field", Vec::<i32>::new());
        assert_eq!(expr.key(), "field");
        assert_eq!(expr.op, ExprOp::In);
        assert_eq!(expr.value(), &json!([]));
    }

    #[test]
    fn store_query_expr_in_single() {
        let expr = Expr::r#in("field", vec!["only"]);
        assert_eq!(expr.key(), "field");
        assert_eq!(expr.op, ExprOp::In);
        assert_eq!(expr.value(), &json!(["only"]));
    }

    #[test]
    fn filter_push_and_or_build_nested_trees() {
        use super::{Filter, FilterExpr, FilterType};

        let nested = Filter::or().expr(Expr::eq("a", 1));
        let outer = Filter::and().expr(Expr::eq("b", 2)).push(nested);
        assert_eq!(outer.r#type, FilterType::And);
        assert_eq!(outer.exprs.len(), 2);
        match &outer.exprs[1] {
            FilterExpr::Filter(inner) => {
                assert_eq!(inner.r#type, FilterType::Or);
                assert_eq!(inner.exprs.len(), 1);
            }
            FilterExpr::Expr(_) => panic!("push must nest a filter"),
        }

        let empty = Filter::or();
        assert_eq!(empty.r#type, FilterType::Or);
        assert!(empty.exprs.is_empty());
    }

    #[test]
    fn query_default_matches_new() {
        use super::Query;

        let default = Query::default();
        let new = Query::new();
        assert_eq!(default.offset, new.offset);
        assert_eq!(default.limit, new.limit);
        assert!(default.filter.is_none());
        assert!(default.order_by.is_empty());
        assert_eq!(new.limit, 100000);
    }

    #[test]
    fn query_json_conversions_round_trip_and_reject_bad_input() {
        use super::{Query, Sort};

        let query = Query::new().offset(5).limit(10).order("ts", Sort::Desc);
        let value: serde_json::Value = query.try_into().unwrap();
        assert_eq!(value["offset"], json!(5));
        assert_eq!(value["limit"], json!(10));
        assert_eq!(value["order_by"][0]["field"], json!("ts"));

        let restored = Query::try_from(value).unwrap();
        assert_eq!(restored.offset, 5);
        assert_eq!(restored.limit, 10);
        assert_eq!(restored.order_by.len(), 1);
        assert_eq!(restored.order_by[0].order, Sort::Desc);

        let err = Query::try_from(json!("nope")).unwrap_err();
        assert!(matches!(err, crate::StoreError::Convert(_)));
    }
}
