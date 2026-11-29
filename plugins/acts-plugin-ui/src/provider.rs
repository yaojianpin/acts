//! The A2UI provider: a step's declaration → the envelope stream, and the
//! data sources behind it.

use crate::{PACKAGE_ID, http, spec};
use acts::{
    ActError, UiContext, UiProvider, Vars,
    ui::{DATA_SOURCE_KEY, resolve_templates},
};
use serde_json::{Value as JsonValue, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

/// The surfaces the provider rendered, keyed `"{pid}/{tid}"` — what the
/// plugin's terminal close consumes.
pub(crate) type Rendered = Arc<Mutex<HashMap<String, String>>>;

/// The a2ui v1.0 provider: declaration → envelope stream.
pub struct A2uiProvider {
    config: crate::UiConfig,
    rendered: Rendered,
}

impl A2uiProvider {
    pub(crate) fn new(config: crate::UiConfig, rendered: Rendered) -> Self {
        Self { config, rendered }
    }

    /// A provider without the render bookkeeping — the close path only.
    pub(crate) fn bare(config: crate::UiConfig) -> Self {
        Self::new(config, Arc::default())
    }
}

#[async_trait::async_trait]
impl UiProvider for A2uiProvider {
    fn name(&self) -> &str {
        // the `acts.ui.a2ui` package id: the catalog entry and the parser
        // share one name (see [`crate::PACKAGE_ID`])
        PACKAGE_ID
    }

    async fn schema(&self, declaration: &JsonValue) -> Option<JsonValue> {
        derive_decision_schema(declaration)
    }

    async fn render(&self, ctx: &UiContext) -> acts::Result<Vec<JsonValue>> {
        let surface = format!("{}/{}", ctx.pid, ctx.tid);
        let envelopes = match spec::spec_of(ctx)? {
            spec::Spec::Simple { components } => {
                self.render_simple(ctx, components, &surface).await?
            }
            spec::Spec::Passthrough(envelopes) => {
                for envelope in envelopes {
                    spec::validate_envelope(envelope)?;
                }
                envelopes
                    .iter()
                    .map(|envelope| {
                        spec::substitute_placeholders(envelope, &surface, &ctx.pid, &ctx.tid)
                    })
                    .collect()
            }
        };
        self.rendered
            .lock()
            .unwrap()
            .insert(surface.clone(), surface);
        Ok(envelopes)
    }

    async fn close(&self, ctx: &UiContext) -> acts::Result<Vec<JsonValue>> {
        Ok(vec![json!({
            "version": "1.0",
            "deleteSurface": { "surfaceId": format!("{}/{}", ctx.pid, ctx.tid) },
        })])
    }

    async fn data(
        &self,
        ctx: &UiContext,
        source: &str,
        // the caller's args ride `ctx.args`; the trait keeps the param
        _args: &Vars,
    ) -> acts::Result<JsonValue> {
        self.fetch_source(ctx, source).await
    }
}

impl A2uiProvider {
    async fn render_simple(
        &self,
        ctx: &UiContext,
        components: &[JsonValue],
        surface: &str,
    ) -> acts::Result<Vec<JsonValue>> {
        let roots = components
            .iter()
            .filter(|component| component.get("id").and_then(JsonValue::as_str) == Some("root"))
            .count();
        if roots != 1 {
            return Err(ActError::Action(format!(
                "the ui components must carry exactly one 'root' component; found {roots}"
            )));
        }
        let mut create = json!({
            "surfaceId": surface,
            "catalogId": ctx
                .ui
                .get("catalogId")
                .and_then(JsonValue::as_str)
                .unwrap_or(spec::BASIC_CATALOG),
            "sendDataModel": ctx
                .ui
                .get("sendDataModel")
                .and_then(JsonValue::as_bool)
                .unwrap_or(true),
        });
        if let Some(theme) = ctx.ui.get("theme") {
            create["theme"] = theme.clone();
        }
        let mut envelopes = vec![json!({ "version": "1.0", "createSurface": create })];

        // static data sources fetch here; lazy ones wait for their `ui:data`
        let mut data_model = ctx
            .ui
            .get("dataModel")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if let Some(sources) = ctx.ui.get(DATA_SOURCE_KEY).and_then(JsonValue::as_object) {
            for (name, source) in sources {
                if source
                    .get("lazy")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false)
                {
                    continue;
                }
                let value = self.fetch_source(ctx, name).await?;
                let path = source
                    .get("path")
                    .and_then(JsonValue::as_str)
                    .unwrap_or(&format!("/{name}"))
                    .to_string();
                spec::merge_at(&mut data_model, &path, value)?;
            }
        }

        envelopes.push(json!({
            "version": "1.0",
            "updateComponents": { "surfaceId": surface, "components": components },
        }));
        if data_model.as_object().is_some_and(|map| !map.is_empty()) {
            envelopes.push(json!({
                "version": "1.0",
                "updateDataModel": {
                    "surfaceId": surface,
                    "path": "/",
                    "value": data_model,
                },
            }));
        }
        Ok(envelopes)
    }

    /// One named data source: resolve its templates (plain scope names, the
    /// `vars` object and the caller's `args` object), then fetch it under
    /// the config's egress contract.
    pub(crate) async fn fetch_source(
        &self,
        ctx: &UiContext,
        name: &str,
    ) -> acts::Result<JsonValue> {
        let source = ctx
            .ui
            .get(DATA_SOURCE_KEY)
            .and_then(|sources| sources.get(name))
            .cloned()
            .ok_or_else(|| {
                ActError::NotFound(format!(
                    "the ui of step '{}' declares no data source '{name}'",
                    ctx.name
                ))
            })?;
        let resolved = resolve_templates(&source, &scope_pairs(ctx))?;
        let url = resolved
            .get("url")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| ActError::Action(format!("the data source '{name}' declares no 'url'")))?
            .to_string();
        http::fetch(&self.config, name, &url, &resolved).await
    }
}

/// The provider's evaluation scope: the act's own scope as plain names (the
/// evaluator also exposes them as the `vars` object) plus the caller's
/// `args` as an object — `${{ args.parentId }}`.
fn scope_pairs(ctx: &UiContext) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = ctx
        .inputs
        .to_value()
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(name, value)| (name.clone(), value.to_string()))
                .collect()
        })
        .unwrap_or_default();
    pairs.push(("args".to_string(), ctx.args.to_value().to_string()));
    pairs
}

/// The decision contract the layout declares (`doc/design/ui.md` §6.5),
/// derived for [`UiProvider::schema`]: every button's `action.event.context`
/// names a key the decision submits, and its value names the shape —
///
/// - a literal is the only value that key may carry; the same key bound to
///   distinct literals across buttons becomes the enum of them
///   (`decision: "approve" | "reject"`),
/// - a `@path` into a `ChoicePicker`'s value binding becomes the picker's
///   option values (the single-select string list the component writes),
/// - a `@path` into a `TextField` becomes `number` for the `number`
///   variant, `string` otherwise,
/// - a `TextField`/`ChoicePicker` declaring a `required` check (`@checks`
///   or the legacy `checks` mixin with `@call: required`) adds the matching
///   non-empty rule — `minLength: 1` for text, `minItems: 1` for a picker —
///   so the same check the renderer shows is enforced before the decision is
///   stored,
/// - a key bound by every button is `required`; a key bound by no button
///   is client-local and rejected (`additionalProperties: false`),
/// - `sendDataModel: true` adds the optional `dataModel` key the client
///   merges into the outputs.
///
/// `None` for a passthrough declaration (`envelopes`): the author's own
/// envelopes carry no derivable form. No components either way (an empty
/// surface) yields no keys to derive, so `None` too.
pub(crate) fn derive_decision_schema(declaration: &JsonValue) -> Option<JsonValue> {
    let components = declaration.get("components")?.as_array()?;
    let send_data_model = declaration
        .get("sendDataModel")
        .and_then(JsonValue::as_bool)
        .unwrap_or(true);

    // the field components bound to a data-model path: the type source for
    // whatever a button's context binds
    let mut pickers: HashMap<&str, (Vec<&str>, bool)> = HashMap::new();
    let mut fields: HashMap<&str, &str> = HashMap::new();
    // a field whose component declares a `required` check: its submitted
    // value must also satisfy the type's non-empty rule (`minLength` /
    // `minItems`), not just be present
    let mut required_paths: HashSet<&str> = HashSet::new();
    for component in components {
        let kind = component.get("component").and_then(JsonValue::as_str);
        let path = component
            .get("value")
            .and_then(|binding| binding.get("@path"))
            .and_then(JsonValue::as_str);
        let Some((kind, path)) = kind.zip(path) else {
            continue;
        };
        if declares_required_check(component) {
            required_paths.insert(path);
        }
        match kind {
            "ChoicePicker" => {
                let values: Vec<&str> = component
                    .get("options")
                    .and_then(JsonValue::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|option| option.get("value"))
                    .filter_map(JsonValue::as_str)
                    .collect();
                if !values.is_empty() {
                    let single = component.get("variant").and_then(JsonValue::as_str)
                        == Some("mutuallyExclusive");
                    pickers.insert(path, (values, single));
                }
            }
            "TextField" => {
                fields.insert(
                    path,
                    component
                        .get("variant")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("shortText"),
                );
            }
            _ => {}
        }
    }

    // the buttons' context bindings, per key
    let mut buttons: Vec<Vec<(&str, &JsonValue)>> = Vec::new();
    for component in components {
        if component.get("component").and_then(JsonValue::as_str) != Some("Button") {
            continue;
        }
        let Some(context) = component
            .pointer("/action/event/context")
            .and_then(JsonValue::as_object)
        else {
            continue;
        };
        if context.is_empty() {
            continue;
        }
        buttons.push(
            context
                .iter()
                .map(|(name, value)| (name.as_str(), value))
                .collect(),
        );
    }
    if buttons.is_empty() {
        return None;
    }

    let count = buttons.len();
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    let mut keys: Vec<&str> = buttons
        .iter()
        .flat_map(|context| context.iter().map(|(key, _)| *key))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    for key in keys {
        let bound = buttons
            .iter()
            .filter(|context| context.iter().any(|(name, _)| *name == key))
            .count();
        if bound == count {
            required.push(key.to_string());
        }
        // the distinct sources this key is bound to across its buttons
        let sources: Vec<&JsonValue> = buttons
            .iter()
            .filter_map(|context| {
                context
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, binding)| *binding)
            })
            .collect();
        let property = derive_property(&sources, &pickers, &fields, &required_paths);
        properties.insert(key.to_string(), property);
    }
    if send_data_model {
        properties.insert("dataModel".to_string(), json!({}));
    }
    Some(json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    }))
}

/// Whether a component declares an A2UI `required` check (the `@checks`
/// mixin or its legacy bare `checks` name). The renderer shows the check's
/// message; the derived decision schema enforces the same non-empty rule
/// server-side.
fn declares_required_check(component: &JsonValue) -> bool {
    ["@checks", "checks"].iter().any(|key| {
        component
            .get(*key)
            .and_then(JsonValue::as_array)
            .is_some_and(|checks| {
                checks.iter().any(|check| {
                    check
                        .get("condition")
                        .and_then(|condition| condition.get("@call"))
                        .and_then(JsonValue::as_str)
                        == Some("required")
                })
            })
    })
}

/// The property schema for one submitted key, from the distinct bindings its
/// buttons declare. Bindings that disagree (a literal here, a path there, two
/// different fields) leave the key unconstrained — the layout is ambiguous,
/// so the kernel enforces only what the layout states unambiguously.
fn derive_property(
    sources: &[&JsonValue],
    pickers: &HashMap<&str, (Vec<&str>, bool)>,
    fields: &HashMap<&str, &str>,
    required_paths: &HashSet<&str>,
) -> JsonValue {
    let mut literals: Vec<&str> = Vec::new();
    let mut paths: Vec<&str> = Vec::new();
    for source in sources {
        match source.get("@path").and_then(JsonValue::as_str) {
            Some(path) => paths.push(path),
            None => {
                if let Some(literal) = source.as_str() {
                    literals.push(literal);
                } else {
                    return json!({});
                }
            }
        }
    }
    if !literals.is_empty() && paths.is_empty() {
        literals.sort_unstable();
        literals.dedup();
        return json!({ "type": "string", "enum": literals });
    }
    if literals.is_empty() && paths.iter().all(|path| *path == paths[0]) {
        let path = paths[0];
        if let Some((values, single)) = pickers.get(path) {
            let mut property = json!({
                "type": "array",
                "items": { "type": "string", "enum": values },
            });
            // a mutually-exclusive picker submits exactly one string list;
            // an empty selection is not a decision the layout declares. A
            // required check makes even a multi-select non-empty.
            if *single || required_paths.contains(path) {
                property["minItems"] = json!(1);
            }
            return property;
        }
        if let Some(variant) = fields.get(path) {
            let mut property =
                json!({ "type": if *variant == "number" { "number" } else { "string" } });
            // text fields are strings; a required check additionally means
            // the string cannot be empty
            if *variant != "number" && required_paths.contains(path) {
                property["minLength"] = json!(1);
            }
            return property;
        }
    }
    json!({})
}
