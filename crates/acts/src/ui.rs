//! Declared UI for human acts ([`crate::model::Step::ui`]).
//!
//! The model declares a UI per step and runs it through a UI package: the
//! step's `uses` id names the package *and* the [`UiProvider`] registered
//! under that same id (the kernel routes a declaration to that provider;
//! the shipped dialect is the `acts.ui.a2ui` package, `acts-plugin-ui`,
//! whose Irq run-as parks the act). The provider's envelopes go back to the
//! clients as `type: "ui"` messages. A client asks with the `ui:fetch`
//! action (`{ pid, tid }`); a lazy data source asks with `ui:data`
//! (`{ pid, tid, source, args }`). Both share one authorization gate: an
//! explicit grant on the action, or being the act's owner / active
//! delegatee (see `doc/design/ui.md`).
//!
//! The kernel never interprets the provider's payload: it only hands the
//! `dataSource` subtree over untouched (the provider templates it itself —
//! lazy sources resolve per `ui:data` call against the caller's `args`),
//! resolves `${{ }}` templates across the rest against the act's scope,
//! wraps each envelope in a message and emits it (`emit_req` — a
//! `type: "ui"` message is a transient render payload, not an acked
//! workflow event).

use crate::{
    ActError, Engine, Message, MessageState, Principal, Vars,
    scheduler::shell::{Assign, Assignment, Delegation},
    utils::{self, Id},
};
use parking_lot::RwLock;
use serde_json::{Map, Value as JsonValue, json};
use std::{collections::HashMap, sync::Arc};

/// The message type the envelopes ride.
pub const MESSAGE_TYPE: &str = "ui";

/// The declaration key holding the provider's named data sources. The
/// kernel leaves the whole subtree un-resolved: the lazy sources resolve
/// per `ui:data` call against the caller's `args`, which only the provider
/// sees (it templates them itself, see `acts-plugin-ui`).
pub const DATA_SOURCE_KEY: &str = "dataSource";

/// Wire keys of a `type: "ui"` message's `inputs`.
pub const WIRE_PROVIDER: &str = "provider";
pub const WIRE_SURFACE: &str = "surfaceId";
pub const WIRE_ENVELOPE: &str = "ui";
pub const WIRE_OPTIONS: &str = "options";

/// What a provider renders from: the act's identity, its assignment and its
/// scope, plus the declaration (`${{ }}` resolved; the `dataSource` subtree
/// left for the provider to template against [`Self::args`]).
#[derive(Clone, Debug)]
pub struct UiContext {
    /// process id
    pub pid: String,
    /// task (execution instance) id
    pub tid: String,
    /// node id of the declaring step
    pub nid: String,
    /// model id
    pub mid: String,
    /// node name of the declaring step
    pub name: String,
    /// the act's state word (`interrupted` while it waits for a decision)
    pub state: String,
    /// the act's package
    pub uses: Option<String>,
    /// the assignment's owner (`#assignment`), when the act declares one
    pub owner: Option<String>,
    /// the act's assignee — the owner unless delegated
    pub assignee: Option<String>,
    /// the run model's resource name; the delivery gate reads it on every
    /// `type: "ui"` envelope, the same way it reads a workflow message
    pub rn: Option<String>,
    /// the act's own scope data (resolved inputs included), private keys out
    pub inputs: Vars,
    /// the declaration: `dataSource` left for the provider, `${{ }}` resolved
    pub ui: JsonValue,
    /// the `ui:data` caller's args; empty for render and close
    pub args: Vars,
}

/// One installed UI dialect. `render` answers the request pipeline; `close`
/// answers the act's end; `data` answers a lazy source. Every envelope is
/// provider-native JSON — the kernel only wraps and emits it.
#[async_trait::async_trait]
pub trait UiProvider: Send + Sync {
    /// The registration name — the step's `uses` id routes to it.
    fn name(&self) -> &str;

    /// The JSON Schema a client's decision (`act:complete` / `act:submit`)
    /// must satisfy, derived from `declaration` — the dynamic layout is the
    /// contract: the buttons' `action.event.context` bindings name the
    /// submitted keys, the value bindings and literals name their shapes.
    /// The kernel validates the decision payload against this before
    /// anything durable exists; a violating decision is refused (`400`) and
    /// the act keeps waiting, so the submitter corrects the form. `None` =
    /// no opinion (any well-named payload passes).
    async fn schema(&self, declaration: &JsonValue) -> Option<JsonValue> {
        let _ = declaration;
        None
    }

    /// The envelopes a `ui:fetch` for `(pid, tid)` answers with. A provider
    /// that produces nothing must fail instead of returning an empty stream.
    async fn render(&self, ctx: &UiContext) -> crate::Result<Vec<JsonValue>>;

    /// The envelopes the act's end answers with; empty by default. A dialect
    /// with surfaces returns its removal message here (a2ui: `deleteSurface`).
    async fn close(&self, _ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
        Ok(Vec::new())
    }

    /// The value of one lazy data source (`ui:data`). The default refuses:
    /// a source the provider does not declare does not exist.
    async fn data(&self, ctx: &UiContext, source: &str, _args: &Vars) -> crate::Result<JsonValue> {
        Err(ActError::NotFound(format!(
            "the ui of step '{}' declares no data source '{source}'",
            ctx.name
        )))
    }
}

/// The installed providers, keyed by [`UiProvider::name`]. One name, one
/// provider: a second registration under a taken name is refused — the name
/// *is* the registrant's identity, so a re-registration cannot be told apart
/// from a different provider claiming the same dialect.
#[derive(Clone, Default)]
pub struct UiRegistry {
    providers: Arc<RwLock<HashMap<String, Arc<dyn UiProvider>>>>,
}

impl UiRegistry {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Install `provider` under its own name. Refuses a name already taken.
    pub(crate) fn register(&self, provider: Arc<dyn UiProvider>) -> crate::Result<()> {
        let name = provider.name().to_string();
        let mut providers = self.providers.write();
        if providers.contains_key(&name) {
            return Err(ActError::Config(format!(
                "ui provider '{name}' is already registered"
            )));
        }
        providers.insert(name, provider);
        Ok(())
    }

    /// The provider registered under `name`.
    pub fn get(&self, name: &str) -> Option<Arc<dyn UiProvider>> {
        self.providers.read().get(name).cloned()
    }

    /// How many providers are installed.
    pub fn len(&self) -> usize {
        self.providers.read().len()
    }

    /// Whether no provider is installed.
    pub fn is_empty(&self) -> bool {
        self.providers.read().is_empty()
    }
}

impl std::fmt::Debug for UiRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiRegistry")
            .field("providers", &self.len())
            .finish()
    }
}

/// Wrap one envelope per message. `inputs.options` carries `pid`/`tid` so a
/// client can subscribe with glob filters (`channel.rs` matches custom
/// options against exactly this map); `inputs.a2ui` is the envelope itself.
pub fn envelope_messages(
    ctx: &UiContext,
    provider: &str,
    surface: &str,
    envelopes: &[JsonValue],
    state: MessageState,
    name: &str,
) -> Vec<Message> {
    envelopes
        .iter()
        .map(|envelope| {
            let mut message = Message {
                id: utils::shortid(),
                r#type: MESSAGE_TYPE.to_string(),
                name: name.to_string(),
                pid: ctx.pid.clone(),
                tid: ctx.tid.clone(),
                nid: ctx.nid.clone(),
                mid: ctx.mid.clone(),
                state,
                timestamp: utils::time::timestamp(),
                // The delivery gate answers a `type: "ui"` envelope exactly
                // like a workflow message: the act's people see it, and a
                // subject holding the run's resource grant sees it. A render
                // prepared for one caller is therefore never leaked to a
                // subscriber the resource policy does not admit.
                rn: ctx.rn.clone(),
                owner: ctx.owner.clone(),
                assignee: ctx.assignee.clone(),
                ..Default::default()
            };
            message.inputs.set(WIRE_PROVIDER, provider);
            message.inputs.set(WIRE_SURFACE, surface);
            message.inputs.set(WIRE_ENVELOPE, envelope.clone());
            // the pid/tid map the channel's custom-options glob matches, so a
            // client subscribes to exactly this act's render stream
            message
                .inputs
                .set(WIRE_OPTIONS, json!({ "pid": ctx.pid, "tid": ctx.tid }));

            message
        })
        .collect()
}

/// Resolve `${{ }}` templates across a declaration. Strings keep their type
/// when the whole value is one template; embedded templates resolve into the
/// string. A template the scope cannot answer fails the request (`400`) — a
/// half-rendered surface is worse than none.
///
/// Public for providers: a provider that owns part of the declaration (the
/// a2ui `dataSource` subtree, which the kernel leaves un-resolved) templates
/// that part itself against its own scope — plain scope names plus an
/// `args` object for the caller's `ui:data` args.
pub fn resolve_templates(
    value: &JsonValue,
    scope: &[(String, String)],
) -> crate::Result<JsonValue> {
    match value {
        JsonValue::String(text) => expand_string(text, scope),
        JsonValue::Array(items) => items
            .iter()
            .map(|item| resolve_templates(item, scope))
            .collect::<crate::Result<Vec<_>>>()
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

fn expand_string(text: &str, scope: &[(String, String)]) -> crate::Result<JsonValue> {
    // A whole-string template resolves to the expression's own value.
    if let Some(expr) = utils::get_expr(text) {
        return evaluate_scope_expr(&expr, scope).ok_or_else(|| {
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

fn pop_str(options: &mut Vars, key: &str) -> crate::Result<String> {
    options
        .pop::<String>(key)
        .ok_or_else(|| ActError::Action(format!("{key} is required")))
}

/// Everything the pipeline needs after the gate: the routed provider, the
/// surface id it addresses and the context it renders from.
pub(crate) struct PreparedUi {
    pub provider: Arc<dyn UiProvider>,
    pub surface: String,
    pub ctx: UiContext,
}

/// The gate + context build both `ui:fetch` and `ui:data` share.
///
/// Authorization: an explicit grant on `action` is one way in; being the
/// act's owner or active delegatee is the other (the kernel's own decision
/// check decides that path). Neither implies the other: a grant holder who
/// is nothing to the act may read its declaration, an owner without grants
/// may still render their own act.
pub(crate) async fn prepare(
    engine: &Engine,
    principal: &Principal,
    action: &str,
    pid: &str,
    tid: &str,
    args: Vars,
) -> crate::Result<PreparedUi> {
    if !principal.is_authenticated() {
        return Err(ActError::Unauthenticated(
            "the ui actions need an authenticated caller".to_string(),
        ));
    }
    let runtime = engine.runtime();
    let store = runtime.store();
    // the state, the assignment and the scope all live in the aggregate
    // snapshot — the kernel's one authorization source (`#assignment` is
    // private state and never lands in the durable vars rows)
    let snapshot = runtime
        .workers()
        .snapshot(pid)
        .await?
        .ok_or_else(|| ActError::NotFound(format!("cannot find the process '{pid}'")))?;
    // the wire tid is a hash of (pid, node, generation): find the execution
    // it names, latest generation first (the same resolution the kernel's
    // own assignment read uses)
    let task = snapshot
        .tasks
        .keys()
        .filter(|id| id.wire(pid) == tid)
        .max_by_key(|id| id.generation)
        .cloned()
        .ok_or_else(|| ActError::NotFound(format!("cannot find tasks by '{tid}'")))?;
    let task_state = snapshot
        .tasks
        .get(&task)
        .map(|task| task.state)
        .ok_or_else(|| ActError::NotFound(format!("cannot find tasks by '{tid}'")))?;
    if task_state.is_terminal() {
        return Err(ActError::Conflict(format!(
            "the act '{pid}/{tid}' is already settled (state '{}')",
            task_state.as_str()
        )));
    }
    let assignment = Assignment::of(&snapshot, &task)?;
    let delegation = Delegation::of(&snapshot, &task)?;
    if principal.check(action).is_err() {
        let node = format!("{pid}/{tid}");
        let related = match assignment.as_ref() {
            None => false,
            Some(assignment) => Assign::authorize_decision(
                Some(assignment),
                delegation.as_ref(),
                Some(principal.subject()),
                None,
                &node,
                utils::time::time_millis(),
            )
            .is_ok(),
        };
        if !related {
            return Err(ActError::Denied(format!(
                "caller '{}' may not open the ui of act '{node}' without the '{action}' grant",
                principal.subject()
            )));
        }
    }
    // the durable row carries the declaration and the names
    let row_id = Id::new(pid, tid).id();
    let task_row = store
        .tasks()
        .find(&row_id)
        .await?
        .ok_or_else(|| ActError::NotFound(format!("cannot find tasks by '{row_id}'")))?;
    let node_data: crate::scheduler::core::model::view::NodeData =
        serde_json::from_str(&task_row.node_data).map_err(|error| {
            ActError::Runtime(format!(
                "the act '{pid}/{tid}' carries a broken node: {error}"
            ))
        })?;
    let Some(declared) = node_data.content.ui() else {
        return Err(ActError::NotFound(format!(
            "the step '{}' declares no ui",
            node_data.id
        )));
    };

    // the package key is the UI provider name
    let Some(provider) = node_data.content.uses() else {
        return Err(ActError::NotFound(format!(
            "the step '{}' declares no uses",
            node_data.id
        )));
    };

    let mut spec = declared.clone();
    let data_sources = spec
        .as_object_mut()
        .and_then(|map| map.remove(DATA_SOURCE_KEY));
    let scope = crate::scheduler::shell::facts::scope_vars(&snapshot, &task);
    let mut spec = resolve_templates(&spec, &scope)?;
    if let (Some(map), Some(raw)) = (spec.as_object_mut(), data_sources) {
        map.insert(DATA_SOURCE_KEY.to_string(), raw);
    }
    let provider = runtime
        .ui_registry()
        .get(&provider)
        .ok_or_else(|| ActError::NotFound(format!("no ui provider '{provider}' is registered")))?;
    let mid = store
        .procs()
        .find(pid)
        .await
        .ok()
        .flatten()
        .map(|proc| proc.mid)
        .unwrap_or_default();
    let uses = match &node_data.content {
        crate::scheduler::core::model::view::NodeContent::Step(step) => step.uses.clone(),
        _ => None,
    };
    // the run model's resource name: the fact the delivery gate reads on the
    // `type: "ui"` envelopes, so a render is scoped like every workflow read
    let rn = crate::scheduler::shell::facts::model_of(&snapshot)
        .ok()
        .flatten()
        .map(|model| model.rn);
    // the act's scope as its inputs: the merged, public names the templates
    // resolved against, back as values. A string decision input is stored
    // bare (`dev box`) — decode tolerantly instead of dropping the name.
    let mut inputs = Vars::new();
    for (name, raw) in &scope {
        let value = serde_json::from_str::<JsonValue>(raw)
            .unwrap_or_else(|_| JsonValue::String(raw.clone()));
        inputs.set(name, value);
    }
    let ctx = UiContext {
        pid: pid.to_string(),
        tid: tid.to_string(),
        nid: node_data.id.clone(),
        mid,
        name: task_row.name.clone(),
        state: task_state.as_str().to_string(),
        uses,
        owner: assignment.as_ref().map(|a| a.owner.clone()),
        assignee: assignment.as_ref().map(|a| a.assignee.clone()),
        rn,
        inputs,
        ui: spec,
        args,
    };
    Ok(PreparedUi {
        provider,
        surface: format!("{pid}/{tid}"),
        ctx,
    })
}

/// `ui:fetch { pid, tid }`: render the act's declared UI and emit each
/// envelope as a `type: "ui"` message. The reply is metadata only — the
/// envelopes themselves flow on the subscription stream, so every client
/// watching the act sees the same ordered render.
pub(crate) async fn fetch(
    engine: &Engine,
    principal: &Principal,
    mut options: Vars,
) -> crate::Result<JsonValue> {
    let pid = pop_str(&mut options, "pid")?;
    let tid = pop_str(&mut options, "tid")?;
    let prepared = prepare(
        engine,
        principal,
        crate::acl::ACTION_UI_FETCH,
        &pid,
        &tid,
        Vars::new(),
    )
    .await?;
    let envelopes = prepared.provider.render(&prepared.ctx).await?;
    if envelopes.is_empty() {
        return Err(ActError::Action(format!(
            "the ui provider '{}' returned no envelopes",
            prepared.provider.name()
        )));
    }
    let messages = envelope_messages(
        &prepared.ctx,
        prepared.provider.name(),
        &prepared.surface,
        &envelopes,
        MessageState::Created,
        "render",
    );
    let runtime = engine.runtime();
    let emitter = runtime.emitter();
    for message in &messages {
        emitter.emit_req(message);
    }
    Ok(json!({
        "provider": prepared.provider.name(),
        "surfaceId": prepared.surface,
        "envelopes": messages.len(),
    }))
}

/// `ui:data { pid, tid, source, args? }`: one lazy source's value. The value
/// rides the reply (A2UI's `agentFunctionResponse` pairing) — the renderer
/// writes it into its own surface data model.
pub(crate) async fn data(
    engine: &Engine,
    principal: &Principal,
    mut options: Vars,
) -> crate::Result<JsonValue> {
    let pid = pop_str(&mut options, "pid")?;
    let tid = pop_str(&mut options, "tid")?;
    let source = pop_str(&mut options, "source")?;
    let args = options.pop::<Vars>("args").unwrap_or_default();
    let prepared = prepare(
        engine,
        principal,
        crate::acl::ACTION_UI_DATA,
        &pid,
        &tid,
        args.clone(),
    )
    .await?;
    let value = prepared
        .provider
        .data(&prepared.ctx, &source, &args)
        .await?;
    Ok(json!({ "value": value }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::apply_as;
    use crate::{ActPackage, ActPackageCatalog, ActPackageDefinition, ActRunAs, Config, Workflow};
    use serde_json::json;
    use std::time::Duration;

    const TEST_PACKAGE: &str = "test.ui.package";

    // ----- registry -----

    struct FixedProvider {
        name: &'static str,
    }

    #[async_trait::async_trait]
    impl UiProvider for FixedProvider {
        fn name(&self) -> &str {
            self.name
        }

        async fn render(&self, _ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
            Ok(vec![json!({"version": "1.0"})])
        }
    }

    #[test]
    fn ui_registry_refuses_a_taken_name_and_answers_get() {
        let registry = UiRegistry::new();
        assert!(registry.is_empty());
        registry
            .register(Arc::new(FixedProvider { name: "test" }))
            .unwrap();
        assert_eq!(registry.len(), 1);
        let error = registry
            .register(Arc::new(FixedProvider { name: "test" }))
            .unwrap_err();
        assert!(error.to_string().contains("already registered"));
        assert!(registry.get("test").is_some());
        assert!(registry.get("other").is_none());
        assert!(format!("{registry:?}").contains("providers: 1"));
    }

    // ----- template resolution -----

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
            (utils::consts::TASK_COST.to_string(), json!(5).to_string()),
        ];
        // the evaluator reads every name the scope holds; the private-key
        // filtering is the merge's job (facts::scope_vars), tested in the
        // kernel's own suite
        assert_eq!(evaluate_scope_expr("amount", &scope), Some(json!(800)));
        assert_eq!(evaluate_scope_expr("amount > 1", &scope), Some(json!(true)));
        assert_eq!(evaluate_scope_expr("#cost", &scope), Some(json!(5)));
        assert_eq!(
            evaluate_scope_expr("#assignment", &scope),
            Some(json!({"owner": "alice"}))
        );
    }

    // ----- wire shape -----

    #[test]
    fn ui_envelope_messages_carry_the_routing_and_the_envelope() {
        let ctx = UiContext {
            pid: "p1".to_string(),
            tid: "t1".to_string(),
            nid: "approve".to_string(),
            mid: "m1".to_string(),
            name: "approve".to_string(),
            state: "interrupted".to_string(),
            uses: None,
            owner: Some("alice".to_string()),
            assignee: Some("alice".to_string()),
            rn: Some("orders:eu".to_string()),
            inputs: Vars::new(),
            ui: json!({}),
            args: Vars::new(),
        };
        let messages = envelope_messages(
            &ctx,
            "test.provider",
            "p1/t1",
            &[json!({"one": 1}), json!({"two": 2})],
            MessageState::Created,
            "render",
        );
        assert_eq!(messages.len(), 2);
        for (index, message) in messages.iter().enumerate() {
            assert_eq!(message.r#type, "ui");
            assert_eq!(message.name, "render");
            assert_eq!(message.state, MessageState::Created);
            assert_eq!(message.pid, "p1");
            assert_eq!(message.tid, "t1");
            assert_eq!(message.nid, "approve");
            assert_eq!(message.mid, "m1");
            // the delivery gate's facts ride the message
            assert_eq!(message.rn.as_deref(), Some("orders:eu"));
            assert_eq!(message.owner.as_deref(), Some("alice"));
            assert_eq!(message.assignee.as_deref(), Some("alice"));
            assert_eq!(
                message.inputs.get::<String>(WIRE_PROVIDER).unwrap(),
                "test.provider"
            );
            assert_eq!(message.inputs.get::<String>(WIRE_SURFACE).unwrap(), "p1/t1");
            let envelope: JsonValue = message.inputs.get(WIRE_ENVELOPE).unwrap();
            assert_eq!(
                envelope,
                if index == 0 {
                    json!({"one": 1})
                } else {
                    json!({"two": 2})
                }
            );
        }
        // distinct message ids
        assert_ne!(messages[0].id, messages[1].id);
    }

    #[test]
    fn ui_a_missing_payload_key_is_a_caller_error() {
        let mut options = Vars::new().with("pid", "p1");
        assert!(pop_str(&mut options, "tid").is_err());
        assert_eq!(pop_str(&mut options, "pid").unwrap(), "p1");
    }

    // ----- pipeline on a live engine -----

    use crate::{ChannelOptions, MessageState as State, testing::FlowFixture};

    struct ScriptedProvider {
        envelopes: Vec<JsonValue>,
    }

    #[async_trait::async_trait]
    impl UiProvider for ScriptedProvider {
        fn name(&self) -> &str {
            TEST_PACKAGE
        }

        async fn render(&self, ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
            let _ = ctx;
            Ok(self.envelopes.clone())
        }

        async fn close(&self, _ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
            Ok(vec![json!({"kind": "delete"})])
        }

        async fn data(
            &self,
            _ctx: &UiContext,
            source: &str,
            args: &Vars,
        ) -> crate::Result<JsonValue> {
            if source != "items" {
                return Err(ActError::NotFound(format!("no source '{source}'")));
            }
            Ok(json!({"parent": args.get::<String>("parent").unwrap_or_default()}))
        }
    }

    #[derive(Clone, Debug, Default)]
    struct UiTestPackage;

    #[async_trait::async_trait]
    impl ActPackage for UiTestPackage {
        fn new(_: &Config) -> crate::Result<Self> {
            Ok(Self)
        }

        fn definition() -> ActPackageDefinition {
            ActPackageDefinition {
                id: TEST_PACKAGE,
                name: "Test UI package",
                version: "1.0.0",
                schema: json!({}),
                options: None,
                run_as: ActRunAs::Irq,
                resources: vec![],
                catalog: ActPackageCatalog::Ui,
                desc: "",
                icon: "",
                doc: "",
            }
        }
    }

    fn ui_workflow() -> Workflow {
        Workflow::new()
            .with_id("m-ui")
            .with_rn("orders:eu")
            .with_step(|step| {
                step.with_id("approve")
                    .with_uses(TEST_PACKAGE, Vars::new())
                    .with_owner("alice")
                    .with_ui(json!({
                        "dataModel": { "amount": "${{ amount }}" },
                        "components": [{ "id": "root", "component": "Text" }],
                    }))
            })
            .with_step(|step| {
                step.with_id("plain")
                    .with_uses("acts.core.irq", Vars::new())
            })
    }

    fn policy(name: &str, allow: &[&str]) -> Principal {
        Principal::from_policy(&crate::UserPolicy {
            name: name.to_string(),
            enabled: true,
            allow: allow.iter().map(|a| a.to_string()).collect(),
            deny: Vec::new(),
            patterns: vec!["*".to_string()],
            snapshot: HashMap::new(),
            context: Default::default(),
        })
        .unwrap()
    }

    async fn waiting_fixture() -> (FlowFixture, String, String) {
        // the routing contract in miniature: the step's `uses` id is the
        // installed package the act runs *and* the provider's registration
        // name — without the package the act never announces
        let engine = Engine::builder()
            .add_package::<UiTestPackage>()
            .start()
            .await
            .unwrap();
        let mut fixture = FlowFixture::deploy_on(engine, &ui_workflow()).await;
        let pid = fixture
            .start_with_pid("pui", Vars::new().with("amount", 800))
            .await
            .unwrap();
        let created = fixture.wait_created("approve").await;
        (fixture, pid, created.tid.clone())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_fetch_emits_the_provider_envelopes_as_ui_messages() {
        let (fixture, pid, tid) = waiting_fixture().await;
        let engine = fixture.engine();

        // the subscription filter rides inputs.options: pid + tid globs
        let options = ChannelOptions {
            r#type: "ui".to_string(),
            options: Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
            ..Default::default()
        };
        let (tx, rx) = std::sync::mpsc::channel::<Message>();
        engine.channel_with_options(&options).on_message(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e.inner().clone());
            }
        });
        // a channel for another tid must stay silent
        let other = ChannelOptions {
            r#type: "ui".to_string(),
            options: Vars::new().with("pid", pid.as_str()).with("tid", "other*"),
            ..Default::default()
        };
        let (other_tx, other_rx) = std::sync::mpsc::channel::<Message>();
        engine.channel_with_options(&other).on_message(move |e| {
            let tx = other_tx.clone();
            async move {
                let _ = tx.send(e.inner().clone());
            }
        });

        engine
            .register_ui(Arc::new(ScriptedProvider {
                envelopes: vec![json!({"n": 1}), json!({"n": 2})],
            }))
            .unwrap();

        let principal = Principal::unrestricted();
        let reply = apply_as(
            engine,
            &principal,
            crate::acl::ACTION_UI_FETCH,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap();
        assert_eq!(
            reply,
            json!({"provider": TEST_PACKAGE, "surfaceId": format!("{pid}/{tid}"), "envelopes": 2})
        );

        let mut seen = Vec::new();
        while seen.len() < 2 {
            let message = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(message.r#type, "ui");
            seen.push(message.inputs.get::<JsonValue>(WIRE_ENVELOPE).unwrap());
        }
        assert_eq!(seen, vec![json!({"n": 1}), json!({"n": 2})]);
        assert!(other_rx.recv_timeout(Duration::from_millis(200)).is_err());
    }

    /// A user registry with two known subjects — enough for the engine to
    /// install the emitter's fetch-request and resource gates
    /// (`manages_users`). Neither subject's `rn` patterns cover the run: the
    /// act's owner still reads its render, a stranger must not.
    #[derive(Debug)]
    struct GateAcl;

    fn scoped_policy(name: &str, patterns: &[&str]) -> crate::Principal {
        crate::Principal::from_policy(&crate::UserPolicy {
            name: name.to_string(),
            enabled: true,
            allow: Vec::new(),
            deny: Vec::new(),
            patterns: patterns.iter().map(|p| (*p).to_string()).collect(),
            snapshot: HashMap::new(),
            context: Default::default(),
        })
        .unwrap()
    }

    #[async_trait::async_trait]
    impl crate::AccessControl for GateAcl {
        async fn load(&self, _store: Arc<crate::Store>) -> crate::Result<()> {
            Ok(())
        }

        fn enabled(&self) -> bool {
            true
        }

        fn manages_users(&self) -> bool {
            true
        }

        async fn principal_of(&self, subject: &str) -> Option<crate::Principal> {
            match subject {
                // the act's owner: admitted by ownership though her resource
                // pattern does not cover the run
                "alice" => Some(scoped_policy("alice", &["other:*"])),
                // a known subject with a foreign resource grant: the render
                // must stay out of her stream
                "bob" => Some(scoped_policy("bob", &["other:*"])),
                _ => None,
            }
        }

        fn authenticate(
            &self,
            _token: Option<&str>,
        ) -> std::result::Result<crate::Principal, crate::AclError> {
            Err(crate::AclError::Unauthenticated(
                "the test registry holds no sessions".to_string(),
            ))
        }

        async fn login(
            &self,
            _user: &str,
            _password: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            Err(crate::AclError::Denied(
                "no logins in the test registry".to_string(),
            ))
        }

        async fn refresh(
            &self,
            _refresh_token: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            Err(crate::AclError::Unauthenticated(
                "no logins in the test registry".to_string(),
            ))
        }

        async fn logout(&self, _token: &str) -> crate::Result<bool> {
            Ok(false)
        }

        async fn set_user(&self, _spec: &crate::UserSpec) -> crate::Result<()> {
            Ok(())
        }

        async fn del_user(&self, _name: &str) -> crate::Result<()> {
            Ok(())
        }

        async fn user_names(&self) -> Vec<String> {
            vec!["alice".to_string()]
        }

        async fn get_user(&self, _name: &str) -> Option<serde_json::Value> {
            None
        }
    }

    /// The ui envelope stream is resource-gated per subscriber, exactly like
    /// a workflow message: the act's owner reads its render even without the
    /// run's `rn` grant, and a known subject with a foreign grant never sees
    /// it. The fetch succeeded (the caller is the act's owner), so the
    /// envelopes exist — the delivery gate, not the fetch, decides who gets
    /// them.
    #[tokio::test(flavor = "multi_thread")]
    async fn ui_stream_is_resource_gated_per_subscriber() {
        let engine = Engine::builder()
            .set_acl(Arc::new(GateAcl))
            .add_package::<UiTestPackage>()
            .start()
            .await
            .unwrap();
        let mut fixture = FlowFixture::deploy_on(engine.clone(), &ui_workflow()).await;
        engine
            .register_ui(Arc::new(ScriptedProvider {
                envelopes: vec![json!({"n": 1})],
            }))
            .unwrap();

        // both subscribe through the real transport path: the engine marks
        // each channel with its subject, so the message-delivery gate answers
        // that subject's resource policy
        let subscribe = |subject: &str| {
            let options = ChannelOptions {
                id: format!("{subject}/web"),
                r#type: "ui".to_string(),
                ..Default::default()
            };
            let (tx, rx) = std::sync::mpsc::channel::<Message>();
            engine
                .subscription_channel(subject, &options)
                .on_message(move |e| {
                    let tx = tx.clone();
                    async move {
                        let _ = tx.send(e.inner().clone());
                    }
                });
            rx
        };
        let alice = subscribe("alice");
        let bob = subscribe("bob");

        let pid = fixture
            .start_with_pid("pgate", Vars::new().with("amount", 800))
            .await
            .unwrap();
        let created = fixture.wait_created("approve").await;

        crate::ui::fetch(
            &engine,
            &scoped_policy("alice", &["other:*"]),
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", created.tid.as_str()),
        )
        .await
        .unwrap();

        let message = alice
            .recv_timeout(Duration::from_secs(5))
            .expect("the act's owner must receive the render");
        assert_eq!(message.r#type, "ui");
        assert_eq!(message.rn.as_deref(), Some("orders:eu"));
        assert_eq!(message.owner.as_deref(), Some("alice"));
        let envelope: JsonValue = message.inputs.get(WIRE_ENVELOPE).unwrap();
        assert_eq!(envelope, json!({"n": 1}));

        assert!(
            bob.recv_timeout(Duration::from_millis(300)).is_err(),
            "a subject without the run's rn grant and not the act's person \
             must not receive the render"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_the_owner_renders_without_a_grant_and_a_stranger_is_refused() {
        let (fixture, pid, tid) = waiting_fixture().await;
        let engine = fixture.engine();
        engine
            .register_ui(Arc::new(ScriptedProvider {
                envelopes: vec![json!({"n": 1})],
            }))
            .unwrap();

        // the owner path: no grant on the action, still allowed
        let alice = policy("alice", &[]);
        crate::ui::fetch(
            engine,
            &alice,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap();

        // a stranger holds neither the grant nor the act
        let carol = policy("carol", &[]);
        let error = crate::ui::fetch(
            engine,
            &carol,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ActError::Denied(_)), "{error:?}");

        // an explicit grant opens the act to a stranger
        let bob = policy("bob", &["ui:fetch"]);
        crate::ui::fetch(
            engine,
            &bob,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap();

        // an unauthenticated caller is refused before anything loads
        let error = crate::ui::fetch(
            engine,
            &engine.anonymous(),
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ActError::Unauthenticated(_)), "{error:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_a_step_without_ui_and_an_unregistered_provider_are_not_found() {
        let engine = Engine::builder()
            .add_package::<UiTestPackage>()
            .start()
            .await
            .unwrap();
        let mut fixture = FlowFixture::deploy_on(engine.clone(), &ui_workflow()).await;
        let pid = fixture.start(Vars::new().with("amount", 800)).await;
        let approved = fixture.wait_created("approve").await;
        let engine = fixture.engine();
        let principal = Principal::unrestricted();

        // declaration without a registered provider
        let error = crate::ui::fetch(
            engine,
            &principal,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", approved.tid.as_str()),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&error, ActError::NotFound(message) if message.contains("no ui provider")),
            "{error:?}"
        );

        // registered provider, but the act's step declares no ui
        engine
            .register_ui(Arc::new(ScriptedProvider {
                envelopes: vec![json!({"n": 1})],
            }))
            .unwrap();
        fixture.next(&pid, &approved.tid).await.unwrap();
        let created = fixture.wait_created("plain").await;
        let error = crate::ui::fetch(
            engine,
            &principal,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", created.tid.as_str()),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&error, ActError::NotFound(message) if message.contains("declares no ui")),
            "{error:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_a_settled_act_answers_conflict() {
        let (fixture, pid, tid) = waiting_fixture().await;
        let engine = fixture.engine();
        engine
            .register_ui(Arc::new(ScriptedProvider {
                envelopes: vec![json!({"n": 1})],
            }))
            .unwrap();
        fixture
            .complete(&pid, &tid, Vars::new().with("ok", true))
            .await;
        fixture.wait_message("approve", State::Completed).await;

        let error = crate::ui::fetch(
            engine,
            &Principal::unrestricted(),
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ActError::Conflict(_)), "{error:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn un_an_unknown_task_is_not_found() {
        let fixture = FlowFixture::deploy(&ui_workflow()).await;
        let engine = fixture.engine();
        let error = crate::ui::fetch(
            engine,
            &Principal::unrestricted(),
            Vars::new().with("pid", "nope").with("tid", "t"),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ActError::NotFound(_)), "{error:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_data_answers_the_lazy_source_and_the_context_sees_the_scope() {
        let (fixture, pid, tid) = waiting_fixture().await;
        let engine = fixture.engine();
        let principal = Principal::unrestricted();

        type Captured = Arc<std::sync::Mutex<Option<(JsonValue, Option<String>, Option<i64>)>>>;
        let seen: Captured = Arc::default();
        struct Capture(Captured);
        #[async_trait::async_trait]
        impl UiProvider for Capture {
            fn name(&self) -> &str {
                TEST_PACKAGE
            }
            async fn render(&self, ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
                *self.0.lock().unwrap() = Some((
                    ctx.ui.clone(),
                    ctx.owner.clone(),
                    ctx.inputs.get::<i64>("amount"),
                ));
                Ok(vec![json!({"n": 1})])
            }
            async fn data(
                &self,
                _ctx: &UiContext,
                source: &str,
                _args: &Vars,
            ) -> crate::Result<JsonValue> {
                if source != "items" {
                    return Err(ActError::NotFound(format!("no source '{source}'")));
                }
                Ok(json!({"parent": "dept-1"}))
            }
        }
        engine.register_ui(Arc::new(Capture(seen.clone()))).unwrap();

        crate::ui::fetch(
            engine,
            &principal,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap();
        let (ui, owner, amount) = seen.lock().unwrap().clone().unwrap();
        assert_eq!(ui["dataModel"]["amount"], json!(800));
        assert_eq!(owner.as_deref(), Some("alice"));
        assert_eq!(amount, Some(800));

        // the lazy source answers with the caller's args
        let reply = crate::ui::data(
            engine,
            &principal,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str())
                .with("source", "items")
                .with("args", Vars::new().with("parent", "dept-1")),
        )
        .await
        .unwrap();
        assert_eq!(reply, json!({"value": {"parent": "dept-1"}}));

        // an undeclared source is a NotFound, not a panic
        let error = crate::ui::data(
            engine,
            &principal,
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str())
                .with("source", "nope"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&error, ActError::NotFound(message) if message.contains("no source")),
            "{error:?}"
        );
    }

    /// The kernel's completion contract, end to end through the ui pipeline:
    /// a string decision input reaches the next act's `${{ ... }}`
    /// template. `dev box` used to be stored bare and every strict JSON
    /// decode silently skipped the name, so the successor's `ui:fetch` failed
    /// on the unresolvable template; the scope readers now decode tolerantly
    /// (JSON when it parses, the literal text otherwise).
    #[tokio::test(flavor = "multi_thread")]
    async fn ui_a_string_decision_input_reaches_the_next_act() {
        let engine = Engine::builder()
            .add_package::<UiTestPackage>()
            .start()
            .await
            .unwrap();
        let workflow = Workflow::new()
            .with_id("m-ui-str")
            .with_step(|step| step.with_id("submit").with_uses(TEST_PACKAGE, Vars::new()))
            .with_step(|step| {
                step.with_id("approve")
                    .with_uses(TEST_PACKAGE, Vars::new())
                    .with_ui(json!({
                        "dataModel": { "answer": "${{ answer }}" },
                        "components": [{ "id": "root", "component": "Text" }],
                    }))
            });
        let mut fixture = FlowFixture::deploy_on(engine.clone(), &workflow).await;
        let pid = fixture.start(Vars::new()).await;
        let submitted = fixture.wait_created("submit").await;
        fixture
            .complete(&pid, &submitted.tid, Vars::new().with("answer", "dev box"))
            .await;
        let approved = fixture.wait_created("approve").await;

        type Captured = Arc<std::sync::Mutex<Option<JsonValue>>>;
        let seen: Captured = Arc::default();
        struct Capture(Captured);
        #[async_trait::async_trait]
        impl UiProvider for Capture {
            fn name(&self) -> &str {
                TEST_PACKAGE
            }
            async fn render(&self, ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
                *self.0.lock().unwrap() = Some(ctx.ui.clone());
                Ok(vec![json!({"n": 1})])
            }
        }
        engine.register_ui(Arc::new(Capture(seen.clone()))).unwrap();

        crate::ui::fetch(
            &engine,
            &Principal::unrestricted(),
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", approved.tid.as_str()),
        )
        .await
        .unwrap();
        let ui = seen.lock().unwrap().clone().unwrap();
        assert_eq!(ui["dataModel"]["answer"], json!("dev box"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_a_provider_returning_no_envelopes_fails_the_fetch() {
        struct Empty;
        #[async_trait::async_trait]
        impl UiProvider for Empty {
            fn name(&self) -> &str {
                TEST_PACKAGE
            }
            async fn render(&self, _ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
                Ok(Vec::new())
            }
        }

        let (fixture, pid, tid) = waiting_fixture().await;
        let engine = fixture.engine();
        engine.register_ui(Arc::new(Empty)).unwrap();
        let error = crate::ui::fetch(
            engine,
            &Principal::unrestricted(),
            Vars::new()
                .with("pid", pid.as_str())
                .with("tid", tid.as_str()),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&error, ActError::Action(message) if message.contains("no envelopes")),
            "{error:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_close_answers_the_removal_envelopes() {
        let (fixture, _pid, _tid) = waiting_fixture().await;
        let engine = fixture.engine();
        let provider = ScriptedProvider {
            envelopes: Vec::new(),
        };
        let ctx = UiContext {
            pid: "p".into(),
            tid: "t".into(),
            nid: "n".into(),
            mid: "m".into(),
            name: "approve".into(),
            state: "completed".into(),
            uses: None,
            owner: None,
            assignee: None,
            rn: None,
            inputs: Vars::new(),
            ui: json!({}),
            args: Vars::new(),
        };
        let envelopes = provider.close(&ctx).await.unwrap();
        assert_eq!(envelopes, vec![json!({"kind": "delete"})]);
        let messages = envelope_messages(
            &ctx,
            provider.name(),
            "p/t",
            &envelopes,
            MessageState::Completed,
            "close",
        );
        assert_eq!(messages[0].state, MessageState::Completed);
        assert_eq!(messages[0].name, "close");
        let _ = engine; // the fixture's engine stays alive for the runtime
    }
}
