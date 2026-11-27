//! The A2UI provider: a step's declaration → the envelope stream, and the
//! data sources behind it.

use crate::{PACKAGE_ID, http, spec};
use acts::{
    ActError, UiContext, UiProvider, Vars,
    ui::{DATA_SOURCE_KEY, resolve_templates},
};
use serde_json::{Value as JsonValue, json};
use std::{
    collections::HashMap,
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
