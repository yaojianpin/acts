//! The `${{ }}` template engine, plugin-side. The kernel hands the raw
//! declaration over (`acts::ui::UiSource`); every template in it resolves
//! here, against the act's scope ([`super::provider::scope_pairs`]) — plain
//! scope names, the `vars` object and, for a lazy source, the caller's
//! `args`.
//!
//! Strings keep their type when the whole value is one template; embedded
//! templates resolve into the string. A template the scope cannot answer
//! fails the request (`400`) — a half-rendered surface is worse than none.

use acts::ActError;
use serde_json::{Map, Value as JsonValue};

/// Resolve `${{ }}` templates across a declaration.
pub(crate) fn resolve_templates(
    value: &JsonValue,
    scope: &[(String, String)],
) -> acts::Result<JsonValue> {
    match value {
        JsonValue::String(text) => expand_string(text, scope),
        JsonValue::Array(items) => items
            .iter()
            .map(|item| resolve_templates(item, scope))
            .collect::<acts::Result<Vec<_>>>()
            .map(JsonValue::Array),
        JsonValue::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (key, item) in map {
                out.insert(key.clone(), resolve_templates(item, scope)?);
            }
            Ok(JsonValue::Object(out))
        }
        other => Ok(other.clone()),
    }
}

/// The expression of a whole-string template (`"${{ amount }}"`), trimmed.
fn whole_expr(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("${{")?;
    let inner = rest.strip_suffix("}}")?;
    Some(inner.trim())
}

fn expand_string(text: &str, scope: &[(String, String)]) -> acts::Result<JsonValue> {
    // A whole-string template resolves to the expression's own value.
    if let Some(expr) = whole_expr(text) {
        return evaluate_scope_expr(expr, scope).ok_or_else(|| {
            ActError::Action(format!(
                "the ui template '{text}' does not resolve against the act scope"
            ))
        });
    }
    if !text.contains("${{") {
        return Ok(JsonValue::String(text.to_string()));
    }
    // Embedded templates resolve into the string, left to right.
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 3..];
        let Some(end) = after.find("}}") else {
            // unterminated: keep the rest literally
            out.push_str(&rest[start..]);
            return Ok(JsonValue::String(out));
        };
        let expr = after[..end].trim();
        let value = evaluate_scope_expr(expr, scope).ok_or_else(|| {
            ActError::Action(format!(
                "the ui template '{text}' contains an expression '{expr}' that does \
                 not resolve against the act scope"
            ))
        })?;
        match value {
            JsonValue::String(text) => out.push_str(&text),
            other => out.push_str(&other.to_string()),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    Ok(JsonValue::String(out))
}

/// Evaluate one expression against the scope chain (nearest first): the
/// variables read by their plain scope names. `None` when the expression
/// does not compile, names nothing the scope holds, or has no JSON value.
pub(crate) fn evaluate_scope_expr(expr: &str, scope: &[(String, String)]) -> Option<JsonValue> {
    let program = acts_expr::Expr::compile(expr).ok()?;
    let mut context = acts_expr::Context::new();
    for (name, raw) in scope {
        // a string decision input is stored bare (`dev box`), everything else
        // JSON text — decode tolerantly instead of dropping the name
        let value = serde_json::from_str::<JsonValue>(raw)
            .unwrap_or_else(|_| JsonValue::String(raw.clone()));
        context.set(name.as_str(), acts_expr::Value::from(value));
    }
    program.eval(&context).ok()?.to_json().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope(entries: &[(&str, JsonValue)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn ui_whole_string_templates_keep_their_type() {
        let scope = scope(&[("amount", json!(800)), ("flag", json!(true))]);
        assert_eq!(
            resolve_templates(&json!("${{ amount + 1 }}"), &scope).unwrap(),
            json!(801)
        );
        assert_eq!(
            resolve_templates(&json!("${{ flag }}"), &scope).unwrap(),
            json!(true)
        );
    }

    #[test]
    fn ui_embedded_templates_resolve_into_the_string() {
        let scope = scope(&[("amount", json!(800)), ("actor", json!("alice"))]);
        assert_eq!(
            resolve_templates(&json!("total ${{ amount }} by ${{ actor }}"), &scope).unwrap(),
            json!("total 800 by alice")
        );
    }

    #[test]
    fn ui_nested_values_and_literals_pass_through() {
        let scope = scope(&[("amount", json!(800))]);
        let value = json!({
            "list": ["${{ amount }}", 2, null],
            "map": { "text": "no template", "amount": "${{ amount }}" },
            "number": 5,
            "flag": false,
        });
        assert_eq!(
            resolve_templates(&value, &scope).unwrap(),
            json!({
                "list": [800, 2, serde_json::Value::Null],
                "map": { "text": "no template", "amount": 800 },
                "number": 5,
                "flag": false,
            })
        );
    }

    #[test]
    fn ui_an_unresolvable_template_fails_the_request() {
        let scope = scope(&[("amount", json!(800))]);
        let error = resolve_templates(&json!("${{ missing }}"), &scope).unwrap_err();
        assert!(error.to_string().contains("does not resolve"));
        let error = resolve_templates(&json!("prefix ${{ missing }}"), &scope).unwrap_err();
        assert!(error.to_string().contains("does not resolve"));
    }

    #[test]
    fn ui_an_unterminated_template_stays_literal() {
        let scope = scope(&[("amount", json!(800))]);
        assert_eq!(
            resolve_templates(&json!("oops ${{ amount"), &scope).unwrap(),
            json!("oops ${{ amount")
        );
    }

    #[test]
    fn ui_the_evaluator_reads_what_the_scope_holds() {
        let scope = vec![
            ("amount".to_string(), json!(800).to_string()),
            (
                "#assignment".to_string(),
                json!({"owner":"alice"}).to_string(),
            ),
            ("#cost".to_string(), json!(5).to_string()),
        ];
        // the evaluator reads every name the scope holds; the private-key
        // filtering and the scope assembly are the kernel's job (the act's
        // public scope arrives decoded on the provider's `UiContext`)
        assert_eq!(evaluate_scope_expr("amount", &scope), Some(json!(800)));
        assert_eq!(evaluate_scope_expr("amount > 1", &scope), Some(json!(true)));
        assert_eq!(evaluate_scope_expr("#cost", &scope), Some(json!(5)));
        assert_eq!(
            evaluate_scope_expr("#assignment", &scope),
            Some(json!({"owner": "alice"}))
        );
    }

    #[test]
    fn ui_a_string_decision_input_decodes_tolerantly() {
        // `dev box` used to be stored bare and every strict JSON decode
        // silently skipped the name; the scope readers decode JSON-first,
        // the literal text otherwise
        let scope = scope(&[("answer", json!("dev box"))]);
        assert_eq!(
            resolve_templates(&json!("${{ answer }}"), &scope).unwrap(),
            json!("dev box")
        );
    }
}
