//! The A2UI provider: the act's raw ui source → the envelope stream, sent
//! plugin-side; the data sources behind it; the decision schema the layout
//! derives.

use crate::{PACKAGE_ID, http, message, spec, template};
use acts::{ActError, Engine, MessageState, UiContext, UiProvider, UiRequest, UiSource};
use serde_json::{Value as JsonValue, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

/// The declaration key holding the provider's named data sources. The
/// provider holds the whole subtree out of the render-time resolution: the
/// lazy sources resolve per `ui:data` call against the caller's `args`,
/// which only this provider sees.
pub(crate) const DATA_SOURCE_KEY: &str = "dataSource";

/// The surfaces the provider rendered, keyed `"{pid}/{tid}"` — what the
/// plugin's terminal close consumes.
pub(crate) type Rendered = Arc<Mutex<HashMap<String, String>>>;

/// The a2ui v1.0 provider: declaration → envelope stream.
pub struct A2uiProvider {
    config: crate::UiConfig,
    rendered: Rendered,
    engine: Engine,
}

impl A2uiProvider {
    pub(crate) fn new(config: crate::UiConfig, rendered: Rendered, engine: Engine) -> Self {
        Self {
            config,
            rendered,
            engine,
        }
    }

    /// A provider without the render bookkeeping — the close path only (the
    /// terminal watcher answers `deleteSurface`).
    pub(crate) fn bare(config: crate::UiConfig, engine: Engine) -> Self {
        Self::new(config, Arc::default(), engine)
    }
}

#[async_trait::async_trait]
impl UiProvider for A2uiProvider {
    fn name(&self) -> &str {
        // the `acts.ui.a2ui` package id: the catalog entry and the parser
        // share one name (see [`crate::PACKAGE_ID`])
        PACKAGE_ID
    }

    async fn schema(&self, source: &UiSource, rn: Option<&str>) -> Option<JsonValue> {
        let declaration = self.declaration(source, rn).await.ok()?;
        derive_decision_schema(&declaration)
    }

    async fn fetch(&self, ctx: &UiContext, request: UiRequest) -> acts::Result<JsonValue> {
        match request {
            UiRequest::Fetch => {
                let surface = format!("{}/{}", ctx.pid, ctx.tid);
                let envelopes = self.envelopes(ctx, &surface).await?;
                let messages = message::envelope_messages(
                    ctx,
                    self.name(),
                    &surface,
                    &envelopes,
                    MessageState::Created,
                    "render",
                );
                let count = messages.len();
                self.engine.emit_ui(&messages);
                Ok(json!({
                    "provider": self.name(),
                    "surfaceId": surface,
                    "envelopes": count,
                }))
            }
            UiRequest::Data { source } => {
                let value = self.fetch_source(ctx, &source).await?;
                Ok(json!({ "value": value }))
            }
            // the act's end: the removal stream goes out with the terminal
            // state — the same wire shape the render used, `state=completed`
            UiRequest::Close => {
                let surface = format!("{}/{}", ctx.pid, ctx.tid);
                let envelopes = vec![json!({
                    "version": "1.0",
                    "deleteSurface": { "surfaceId": surface },
                })];
                let messages = message::envelope_messages(
                    ctx,
                    self.name(),
                    &surface,
                    &envelopes,
                    MessageState::Completed,
                    "close",
                );
                self.engine.emit_ui(&messages);
                Ok(json!({ "closed": true }))
            }
        }
    }
}
impl A2uiProvider {
    /// The declaration this provider reads: the ui package's params may name
    /// one stored in the engine's ui data store (`{ "data": "<id>" }` — a
    /// `ui_datas` row, its `rn` matched against the run's model resource);
    /// without an id, the act's inline `Step.ui` declaration. Both reach
    /// here raw.
    async fn declaration(&self, source: &UiSource, rn: Option<&str>) -> acts::Result<JsonValue> {
        let named = source
            .params
            .get("data")
            .and_then(JsonValue::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let Some(id) = named {
            return self.stored_declaration(rn, id).await;
        }
        source.ui.clone().ok_or_else(|| {
            ActError::NotFound(
                "the step declares neither a ui nor a ui data id ('data' in the ui \
                 package's params)"
                    .to_string(),
            )
        })
    }

    /// The declaration behind a `data` id: the `ui_datas` row of that id,
    /// its `data` JSON. A stored declaration is a model-class resource: its
    /// `rn` must cover this run's model `rn` (`None` claims no resource), or
    /// the reference is refused before anything renders.
    async fn stored_declaration(&self, rn: Option<&str>, id: &str) -> acts::Result<JsonValue> {
        let row = self
            .engine
            .store()
            .ui_data()
            .find(id)
            .await?
            .ok_or_else(|| {
                ActError::NotFound(format!(
                    "the ui data '{id}' is not stored (publish it through ui:publish or \
                     seed it through the plugin)"
                ))
            })?;
        if row.provider != self.name() {
            return Err(ActError::NotFound(format!(
                "the ui data '{id}' belongs to the ui provider '{}', not '{}'",
                row.provider,
                self.name()
            )));
        }
        if let Some(pattern) = &row.rn
            && !rn.is_some_and(|run_rn| acts::ui::resource_matches(pattern, run_rn))
        {
            return Err(ActError::NotFound(format!(
                "the ui data '{id}' is scoped to the resource '{pattern}', which this \
                 run does not belong to"
            )));
        }
        serde_json::from_str(&row.data).map_err(|error| {
            ActError::Store(format!(
                "the ui data '{id}' carries a broken declaration: {error}"
            ))
        })
    }

    /// The declaration ready to render: `${{ }}` resolved against the act's
    /// scope (plain names, the `vars` object, the caller's `args`), the
    /// `dataSource` subtree held back — the lazy sources resolve per
    /// `ui:data` call against the caller's `args`.
    async fn resolved_declaration(&self, ctx: &UiContext) -> acts::Result<JsonValue> {
        let mut declaration = self.declaration(&ctx.source, ctx.rn.as_deref()).await?;
        let data_sources = declaration
            .as_object_mut()
            .and_then(|map| map.remove(DATA_SOURCE_KEY));
        let mut resolved = template::resolve_templates(&declaration, &scope_pairs(ctx))?;
        if let (Some(map), Some(raw)) = (resolved.as_object_mut(), data_sources) {
            map.insert(DATA_SOURCE_KEY.to_string(), raw);
        }
        Ok(resolved)
    }

    /// The envelope stream for one fetch. A provider that produces nothing
    /// fails instead of answering an empty stream.
    pub(crate) async fn envelopes(
        &self,
        ctx: &UiContext,
        surface: &str,
    ) -> acts::Result<Vec<JsonValue>> {
        let declaration = self.resolved_declaration(ctx).await?;
        let envelopes = match spec::spec_of(&declaration)? {
            spec::Spec::Simple { components } => {
                self.render_simple(ctx, &declaration, components, surface)
                    .await?
            }
            spec::Spec::Passthrough(envelopes) => {
                for envelope in envelopes {
                    spec::validate_envelope(envelope)?;
                }
                envelopes
                    .iter()
                    .map(|envelope| {
                        spec::substitute_placeholders(envelope, surface, &ctx.pid, &ctx.tid)
                    })
                    .collect()
            }
        };
        if envelopes.is_empty() {
            return Err(ActError::Action(format!(
                "the ui provider '{}' returned no envelopes",
                self.name()
            )));
        }
        self.rendered
            .lock()
            .unwrap()
            .insert(surface.to_string(), surface.to_string());
        Ok(envelopes)
    }

    async fn render_simple(
        &self,
        ctx: &UiContext,
        declaration: &JsonValue,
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
            "catalogId": declaration
                .get("catalogId")
                .and_then(JsonValue::as_str)
                .unwrap_or(spec::BASIC_CATALOG),
            "sendDataModel": declaration
                .get("sendDataModel")
                .and_then(JsonValue::as_bool)
                .unwrap_or(true),
        });
        if let Some(theme) = declaration.get("theme") {
            create["theme"] = theme.clone();
        }
        let mut envelopes = vec![json!({ "version": "1.0", "createSurface": create })];

        // static data sources fetch here; lazy ones wait for their `ui:data`
        let mut data_model = declaration
            .get("dataModel")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if let Some(sources) = declaration
            .get(DATA_SOURCE_KEY)
            .and_then(JsonValue::as_object)
        {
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

    /// One named data source: read it from the raw declaration (inline or
    /// stored), resolve its templates (plain scope names, the `vars` object
    /// and the caller's `args` object), then fetch it under the config's
    /// egress contract.
    pub(crate) async fn fetch_source(
        &self,
        ctx: &UiContext,
        name: &str,
    ) -> acts::Result<JsonValue> {
        let source = self
            .declaration(&ctx.source, ctx.rn.as_deref())
            .await?
            .get(DATA_SOURCE_KEY)
            .and_then(|sources| sources.get(name))
            .cloned()
            .ok_or_else(|| {
                ActError::NotFound(format!(
                    "the ui of step '{}' declares no data source '{name}'",
                    ctx.name
                ))
            })?;
        let resolved = template::resolve_templates(&source, &scope_pairs(ctx))?;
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
/// names a key the decision submits, and its value names the shape.
pub(crate) fn derive_decision_schema(declaration: &JsonValue) -> Option<JsonValue> {
    let components = declaration.get("components")?.as_array()?;
    let send_data_model = declaration
        .get("sendDataModel")
        .and_then(JsonValue::as_bool)
        .unwrap_or(true);

    let mut pickers: HashMap<&str, (Vec<&str>, bool)> = HashMap::new();
    let mut fields: HashMap<&str, &str> = HashMap::new();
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
            if *single || required_paths.contains(path) {
                property["minItems"] = json!(1);
            }
            return property;
        }
        if let Some(variant) = fields.get(path) {
            let mut property =
                json!({ "type": if *variant == "number" { "number" } else { "string" } });
            if *variant != "number" && required_paths.contains(path) {
                property["minLength"] = json!(1);
            }
            return property;
        }
    }
    json!({})
}
