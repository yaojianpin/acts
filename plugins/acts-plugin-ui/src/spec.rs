//! The declaration's shape: which of the two forms it declares, the
//! structural checklist a passthrough envelope must pass (catalog-agnostic —
//! the renderer validates against its catalog), the placeholder
//! substitution and the JSON-pointer merge the static data sources land
//! through.

use acts::ActError;
use serde_json::{Value as JsonValue, json};

/// A2UI v1.0's basic component/function catalog — the default `catalogId`.
pub const BASIC_CATALOG: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

const ENVELOPE_KEYS: [&str; 4] = [
    "createSurface",
    "updateComponents",
    "updateDataModel",
    "deleteSurface",
];

/// The two declaration shapes (mutually exclusive, at least one required).
pub(crate) enum Spec<'a> {
    Simple { components: &'a [JsonValue] },
    Passthrough(&'a [JsonValue]),
}

pub(crate) fn spec_of<'a>(declaration: &'a JsonValue) -> acts::Result<Spec<'a>> {
    let components = declaration.get("components").and_then(JsonValue::as_array);
    let envelopes = declaration.get("envelopes").and_then(JsonValue::as_array);
    match (components, envelopes) {
        (Some(_), Some(_)) => Err(ActError::Action(
            "the ui declares both 'components' and 'envelopes'; keep one".to_string(),
        )),
        (Some(components), None) if components.is_empty() => Err(ActError::Action(
            "the ui declares an empty 'components' array".to_string(),
        )),
        (Some(components), None) => Ok(Spec::Simple { components }),
        (None, Some(envelopes)) if envelopes.is_empty() => Err(ActError::Action(
            "the ui declares an empty 'envelopes' array".to_string(),
        )),
        (None, Some(envelopes)) => Ok(Spec::Passthrough(envelopes)),
        (None, None) => Err(ActError::Action(
            "the ui declares neither 'components' nor 'envelopes'".to_string(),
        )),
    }
}

/// The structural checklist a passthrough envelope must pass: an object with
/// a `version`, exactly one envelope key, a non-empty `surfaceId`, and — for
/// `updateComponents` — a components array with exactly one `root`.
pub fn validate_envelope(envelope: &JsonValue) -> acts::Result<()> {
    let map = envelope
        .as_object()
        .ok_or_else(|| ActError::Action("an envelope must be a json object".to_string()))?;
    if !map.contains_key("version") {
        return Err(ActError::Action(
            "an envelope must carry a 'version'".to_string(),
        ));
    }
    let keys: Vec<&String> = map
        .keys()
        .filter(|key| ENVELOPE_KEYS.contains(&key.as_str()))
        .collect();
    if keys.len() != 1 {
        return Err(ActError::Action(format!(
            "an envelope must carry exactly one of {ENVELOPE_KEYS:?}; found {keys:?}"
        )));
    }
    let key = keys[0].as_str();
    let payload = map.get(key).unwrap_or(&JsonValue::Null);
    let surface = payload.get("surfaceId").and_then(JsonValue::as_str);
    if surface.is_none_or(str::is_empty) {
        return Err(ActError::Action(format!(
            "the '{key}' envelope must name a non-empty 'surfaceId'"
        )));
    }
    if key == "updateComponents" {
        let components = payload
            .get("components")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| {
                ActError::Action(
                    "the 'updateComponents' envelope must carry a 'components' array".to_string(),
                )
            })?;
        if components.is_empty() {
            return Err(ActError::Action(
                "the 'updateComponents' envelope carries no components".to_string(),
            ));
        }
        let roots = components
            .iter()
            .filter(|component| component.get("id").and_then(JsonValue::as_str) == Some("root"))
            .count();
        if roots != 1 {
            return Err(ActError::Action(format!(
                "the 'updateComponents' envelope must carry exactly one 'root'; found {roots}"
            )));
        }
    }
    Ok(())
}

/// `{{surface}}`/`{{pid}}`/`{{tid}}` placeholders, across the whole envelope.
pub(crate) fn substitute_placeholders(
    value: &JsonValue,
    surface: &str,
    pid: &str,
    tid: &str,
) -> JsonValue {
    match value {
        JsonValue::String(text) => JsonValue::String(
            text.replace("{{surface}}", surface)
                .replace("{{pid}}", pid)
                .replace("{{tid}}", tid),
        ),
        JsonValue::Array(items) => items
            .iter()
            .map(|item| substitute_placeholders(item, surface, pid, tid))
            .collect(),
        JsonValue::Object(map) => map
            .iter()
            .map(|(key, item)| {
                (
                    key.clone(),
                    substitute_placeholders(item, surface, pid, tid),
                )
            })
            .collect(),
        other => other.clone(),
    }
}

/// Write `value` at an RFC 6901 JSON pointer under `root`, creating the
/// intermediate objects (or array cells, by index) it walks through.
pub(crate) fn merge_at(root: &mut JsonValue, path: &str, value: JsonValue) -> acts::Result<()> {
    if path.is_empty() || path == "/" {
        *root = value;
        return Ok(());
    }
    if !path.starts_with('/') {
        return Err(ActError::Action(format!(
            "the data source path '{path}' must be a json pointer starting with '/'"
        )));
    }
    let tokens: Vec<String> = path[1..].split('/').map(unescape_pointer).collect();
    let mut cursor = root;
    if !cursor.is_object() {
        *cursor = json!({});
    }
    for (index, token) in tokens.iter().enumerate() {
        let last = index + 1 == tokens.len();
        if last {
            return write_leaf(cursor, token, path, value);
        }
        cursor = match cursor {
            JsonValue::Object(map) => map.entry(token.clone()).or_insert_with(|| json!({})),
            JsonValue::Array(items) => {
                let at = parse_index(token, path)?;
                if at >= items.len() {
                    return Err(past_the_end(path, items.len()));
                }
                &mut items[at]
            }
            _ => return Err(crosses_scalar(path)),
        };
        if !cursor.is_object() && !cursor.is_array() {
            return Err(crosses_scalar(path));
        }
    }
    Ok(())
}

fn write_leaf(
    cursor: &mut JsonValue,
    token: &str,
    path: &str,
    value: JsonValue,
) -> acts::Result<()> {
    match cursor {
        JsonValue::Object(map) => {
            map.insert(token.to_string(), value);
            Ok(())
        }
        JsonValue::Array(items) => {
            let at = parse_index(token, path)?;
            if at > items.len() {
                return Err(past_the_end(path, items.len()));
            }
            if at == items.len() {
                items.push(value);
            } else {
                items[at] = value;
            }
            Ok(())
        }
        _ => Err(crosses_scalar(path)),
    }
}

fn parse_index(token: &str, path: &str) -> acts::Result<usize> {
    token.parse::<usize>().map_err(|_| {
        ActError::Action(format!(
            "the data source path '{path}' names '{token}', not an array index"
        ))
    })
}

fn past_the_end(path: &str, len: usize) -> ActError {
    ActError::Action(format!(
        "the data source path '{path}' runs past the array's end ({len})"
    ))
}

fn crosses_scalar(path: &str) -> ActError {
    ActError::Action(format!("the data source path '{path}' crosses a scalar"))
}

fn unescape_pointer(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_at_writes_leafs_and_creates_the_path() {
        let mut root = json!({});
        merge_at(&mut root, "/items", json!([1])).unwrap();
        assert_eq!(root["items"], json!([1]));
        merge_at(&mut root, "/org/tree/leaf", json!("x")).unwrap();
        assert_eq!(root["org"]["tree"]["leaf"], "x");
        merge_at(&mut root, "/items/1", json!(9)).unwrap();
        assert_eq!(root["items"], json!([1, 9]));
        // writing at the current end appends
        merge_at(&mut root, "/items/2", json!(7)).unwrap();
        assert_eq!(root["items"], json!([1, 9, 7]));
        merge_at(&mut root, "/", json!({"flat": true})).unwrap();
        assert_eq!(root["flat"], json!(true));
        merge_at(&mut root, "/a~1b", json!("slash")).unwrap();
        assert_eq!(root["a/b"], json!("slash"));
    }

    #[test]
    fn merge_at_refuses_broken_paths() {
        let mut root = json!({"scalar": 1, "items": [0]});
        let error = merge_at(&mut root, "no-slash", json!(1)).unwrap_err();
        assert!(error.to_string().contains("json pointer"), "{error:?}");
        let error = merge_at(&mut root, "/scalar/leaf", json!(1)).unwrap_err();
        assert!(error.to_string().contains("scalar"), "{error:?}");
        let error = merge_at(&mut root, "/items/x", json!(1)).unwrap_err();
        assert!(error.to_string().contains("array index"), "{error:?}");
        let error = merge_at(&mut root, "/items/9", json!(1)).unwrap_err();
        assert!(error.to_string().contains("past the array"), "{error:?}");
    }

    #[test]
    fn placeholders_substitute_across_the_envelope() {
        let value = json!({
            "surfaceId": "{{surface}}",
            "list": ["{{pid}}", { "tid": "{{tid}}" }],
        });
        assert_eq!(
            substitute_placeholders(&value, "p1/t1", "p1", "t1"),
            json!({
                "surfaceId": "p1/t1",
                "list": ["p1", { "tid": "t1" }],
            })
        );
    }

    #[test]
    fn the_checklist_rejects_broken_envelopes() {
        let cases: Vec<(JsonValue, &str)> = vec![
            (json!("not an object"), "json object"),
            (json!({"createSurface": { "surfaceId": "s" }}), "version"),
            (
                json!({"version": "1.0", "createSurface": { "surfaceId": "s" }, "deleteSurface": { "surfaceId": "s" }}),
                "exactly one",
            ),
            (json!({"version": "1.0", "deleteSurface": {}}), "surfaceId"),
            (
                json!({"version": "1.0", "updateComponents": { "surfaceId": "s" }}),
                "components",
            ),
            (
                json!({"version": "1.0", "updateComponents": { "surfaceId": "s", "components": [] }}),
                "no components",
            ),
            (
                json!({"version": "1.0", "updateComponents": { "surfaceId": "s", "components": [{ "id": "title" }] }}),
                "exactly one 'root'",
            ),
            (
                json!({"version": "1.0", "updateDataModel": { "surfaceId": "" }}),
                "non-empty",
            ),
            (
                json!({"version": "1.0", "updateDataModel": { "surfaceId": "s", "value": 1 }}),
                "",
            ),
        ];
        for (envelope, needle) in cases {
            if needle.is_empty() {
                validate_envelope(&envelope).unwrap();
                continue;
            }
            let error = validate_envelope(&envelope).unwrap_err();
            assert!(
                error.to_string().contains(needle),
                "expected '{needle}' in {error:?}"
            );
        }
        for envelope in [
            json!({"version": "1.0", "createSurface": { "surfaceId": "s" }}),
            json!({"version": "1.0", "updateDataModel": { "surfaceId": "s", "value": 1 }}),
            json!({"version": "1.0", "deleteSurface": { "surfaceId": "s" }}),
            json!({"version": "1.0", "updateComponents": { "surfaceId": "s", "components": [{ "id": "root" }] }}),
        ] {
            validate_envelope(&envelope).unwrap();
        }
    }

    #[test]
    fn substitution_keeps_scalars_and_walks_containers() {
        // scalars pass through untouched (the `other` arm)
        assert_eq!(substitute_placeholders(&json!(5), "s", "p", "t"), json!(5));
        assert_eq!(
            substitute_placeholders(&json!(true), "s", "p", "t"),
            json!(true)
        );
        // containers walk
        let value = json!({ "list": ["{{pid}}", 1, null], "map": { "tid": "{{tid}}" } });
        assert_eq!(
            substitute_placeholders(&value, "p/t", "p", "t"),
            json!({ "list": ["p", 1, null], "map": { "tid": "t" } })
        );
    }

    #[test]
    fn merge_at_replaces_a_non_object_root_and_descends_arrays() {
        // a scalar root becomes an object when the path needs one
        let mut root = json!("scalar");
        merge_at(&mut root, "/a", json!(1)).unwrap();
        assert_eq!(root["a"], json!(1));

        // mid-walk array descend: the template lands inside a list entry
        let mut root = json!({ "items": [{ "name": "a" }] });
        merge_at(&mut root, "/items/0/amount", json!(42)).unwrap();
        assert_eq!(root["items"][0]["amount"], json!(42));
        let error = merge_at(&mut root, "/items/9/amount", json!(42)).unwrap_err();
        assert!(error.to_string().contains("past the array"), "{error:?}");

        // mid-walk into a scalar cell is refused
        let mut root = json!({ "items": ["text"] });
        let error = merge_at(&mut root, "/items/0/deep", json!(1)).unwrap_err();
        assert!(error.to_string().contains("scalar"), "{error:?}");
    }
}
