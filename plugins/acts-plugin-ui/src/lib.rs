//! The A2UI v1.0 provider for the engine's declared step UI
//! ([`acts::model::Step::ui`], `doc/design/ui.md`).
//!
//! The plugin converts a step's declaration into the A2UI agent-to-renderer
//! message stream (`createSurface` → `updateComponents` → `updateDataModel`)
//! and answers the act's end with `deleteSurface`. Two declaration shapes:
//!
//! - **simple** — `components` (+ optional `catalogId`/`sendDataModel`/
//!   `theme`/`dataModel`): the provider wraps them into the three envelopes,
//!   `surfaceId = "{pid}/{tid}"` ([`provider`]);
//! - **passthrough** — `envelopes`: the author's own v1.0 envelopes,
//!   structurally validated ([`spec`]), with `{{surface}}`/`{{pid}}`/
//!   `{{tid}}` placeholders substituted.
//!
//! One name ties the three pieces together ([`PACKAGE_ID`],
//! `acts.ui.a2ui`): the [`A2uiPackage`] catalog entry the workflow author
//! puts in the step's `uses`, the provider [`UiPlugin::prepare`] registers
//! under that id (the kernel routes a `ui` declaration to the provider
//! named by the step's `uses`), and the parser both refer to.
//!
//! `dataSource` entries are fetched engine-side (static at render, lazy per
//! `ui:data`) under the [`UiConfig`] egress contract ([`http`]): host
//! allowlist, private addresses refused by default, redirects off by
//! default, bounded timeouts and body sizes, JSON-only answers.
//!
//! Note on third-party implementations: the official Agent SDK
//! (`@a2ui/agent`) is TypeScript; the Rust crates (`ag-ui-a2ui` 1.0.0,
//! `a2ui-base` 0.3.1) cover protocol types/envelope validation only — they
//! do not model the acts declaration, the surface convention or the
//! data-source contract, which is the provider's substance. The structural
//! checklist here is deliberately the single versioned point to swap for a
//! validated protocol-types crate if one stabilizes on v1.0.
//!
//! ```rust,no_run
//! use acts::{Engine, ActPlugin};
//! use acts_plugin_ui::UiPlugin;
//!
//! #[tokio::main]
//! async fn main() -> acts::Result<()> {
//!     let engine = Engine::builder().add_plugin(&UiPlugin::new()).start().await?;
//!     Ok(())
//! }
//! ```

mod http;
mod package;
mod provider;
mod spec;

use acts::{ActPlugin, Engine, MessageState, UiContext, UiProvider, envelope_messages};
use serde_json::{Value as JsonValue, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// The package id of the a2ui UI package (`acts.ui.a2ui`) — and the name the
/// [`A2uiProvider`] registers under. One name for the catalog entry and its
/// parser: the kernel routes a declaration that names no `provider` to
/// `acts::ui::DEFAULT_PROVIDER`, which is this id, so the package a client
/// lists and the parser the `ui` JSON reaches are the same registration.
pub const PACKAGE_ID: &str = "acts.ui.a2ui";

pub use http::UiConfig;
pub use package::A2uiPackage;
pub use provider::A2uiProvider;
pub use spec::{BASIC_CATALOG, validate_envelope};

/// The plugin: registers the [`A2uiProvider`] in `prepare` and watches the
/// acts it rendered, so a settled act closes its surface.
#[derive(Clone, Default)]
pub struct UiPlugin {
    config: UiConfig,
}

impl UiPlugin {
    pub fn new() -> Self {
        Self::default()
    }

    /// The plugin with an explicit data-source contract.
    pub fn with_config(config: UiConfig) -> Self {
        Self { config }
    }

    fn provider(&self, rendered: Rendered) -> A2uiProvider {
        A2uiProvider::new(self.config.clone(), rendered)
    }
}

/// The surfaces this plugin rendered, keyed `"{pid}/{tid}"` — the record the
/// terminal close consumes (an act nobody fetched a UI for keeps no surface).
type Rendered = Arc<Mutex<HashMap<String, String>>>;

#[async_trait::async_trait]
impl ActPlugin for UiPlugin {
    async fn prepare(&self, engine: &Engine) -> acts::Result<()> {
        let rendered: Rendered = Arc::default();
        engine.register_ui(Arc::new(self.provider(rendered.clone())))?;
        // the catalog entry: the `acts.ui.a2ui` package whose id is the
        // provider's registration name (the two cannot drift apart)
        engine.add_package::<A2uiPackage>();

        // The act's end closes its surface: the kernel announces the step's
        // terminal state, this plugin removes what it rendered. Nothing is
        // spawned — the handler registers in `prepare`, runs on the emitter.
        let engine = engine.clone();
        let config = self.config.clone();
        engine.channel().on_message(move |e| {
            let rendered = rendered.clone();
            let engine = engine.clone();
            let config = config.clone();
            println!(
                "ui plugin: {} {} {} {}",
                e.inner().pid,
                e.inner().tid,
                e.inner().r#type,
                e.inner().state
            );
            async move {
                if e.r#type != "step" || !is_terminal_state(e.state) {
                    return;
                }
                let key = format!("{}/{}", e.pid, e.tid);
                let Some(surface) = rendered.lock().unwrap().remove(&key) else {
                    return;
                };
                let provider = A2uiProvider::bare(config);
                let ctx = UiContext {
                    pid: e.pid.clone(),
                    tid: e.tid.clone(),
                    nid: e.nid.clone(),
                    mid: e.mid.clone(),
                    name: e.name.clone(),
                    state: e.state.as_ref().to_string(),
                    uses: e.uses.clone(),
                    owner: e.owner.clone(),
                    assignee: e.assignee.clone(),
                    inputs: Default::default(),
                    ui: json!({}),
                    args: Default::default(),
                };
                if let Some(messages) =
                    close_messages(provider.close(&ctx).await, provider.name(), &surface, &ctx)
                {
                    engine.emit_ui(&messages);
                }
            }
        });
        Ok(())
    }
}

fn is_terminal_state(state: MessageState) -> bool {
    matches!(
        state,
        MessageState::Completed
            | MessageState::Error
            | MessageState::Cancelled
            | MessageState::Aborted
            | MessageState::Skipped
            | MessageState::Backed
            | MessageState::Submitted
            | MessageState::Removed
    )
}

/// Turn a provider `close` answer into the terminal `type: "ui"` messages:
/// `Ok(envelopes)` → one message per envelope (`state=completed`), an error
/// → `None` (logged by the caller) — a failed close must not kill the
/// engine's message pump.
fn close_messages(
    result: acts::Result<Vec<JsonValue>>,
    provider: &str,
    surface: &str,
    ctx: &UiContext,
) -> Option<Vec<acts::Message>> {
    match result {
        Ok(envelopes) if !envelopes.is_empty() => Some(envelope_messages(
            ctx,
            provider,
            surface,
            &envelopes,
            MessageState::Completed,
            "close",
        )),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(
                pid = %ctx.pid,
                tid = %ctx.tid,
                error = %error,
                "the a2ui close failed"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests;
