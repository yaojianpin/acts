//! Declared UI for human acts ([`crate::model::Step::ui`]).
//!
//! The model declares a UI per step and runs it through a UI package: the
//! step's `uses` id names the package *and* the [`UiProvider`] registered
//! under that same id (the kernel routes a declaration to that provider;
//! the shipped dialect is the `acts.ui.a2ui` package, `acts-plugin-ui`,
//! whose Irq run-as parks the act).
//!
//! The kernel is the gate and the router, nothing more: it authenticates
//! the caller, reads the act's raw [`UiSource`] — the inline declaration
//! `Step.ui` plus the step's package params, both unresolved — and hands it
//! to the provider. Everything dialect-shaped is the provider's: reading
//! the declaration (a dialect may keep declarations in its own store and
//! let `params` name one by id), the `${{ }}` template resolution against
//! the act scope, the envelope stream and its emission
//! ([`UiProvider::fetch`] sends through [`crate::Engine::emit_ui`]). This
//! module carries no parsing at all; the shipped provider (`acts-plugin-ui`)
//! owns the templates and the wire shape.
//!
//! A client asks with the `ui:fetch` action (`{ pid, tid }`); a lazy data
//! source asks with `ui:data` (`{ pid, tid, source, args }`). Both share
//! one authorization gate: an explicit grant on the action, or being the
//! act's owner / active delegatee (see `doc/design/ui.md`). The envelopes
//! reach clients as `type: "ui"` messages ([`MESSAGE_TYPE`]) — a transient
//! render payload, not an acked workflow event.

use crate::{
    ActError, Engine, Principal, Vars,
    scheduler::shell::{Assign, Assignment, Delegation},
    utils::{self, Id},
};
use parking_lot::RwLock;
use serde_json::Value as JsonValue;
use std::{collections::HashMap, sync::Arc};

/// The message type the provider envelopes ride. The delivery gates key on
/// it (the fetch-request gate and the channel's resource gate), so the
/// vocabulary stays kernel-side even though every ui *behavior* is a
/// plugin's.
pub const MESSAGE_TYPE: &str = "ui";

// The two primitives a provider needs to speak the `type: "ui"` wire: every
// envelope message carries a fresh id and a timestamp. (The rest of
// `crate::utils` stays private.)
pub use crate::utils::{shortid, time::timestamp};

/// What the kernel hands a provider about one act's ui: the raw pieces, no
/// interpretation. `ui` is the step's inline declaration (`Step.ui`); the
/// step's `params` ride beside it — a dialect that stores declarations
/// itself (see `acts-plugin-ui`'s ui data store) reads its data id from
/// there, an inline dialect reads `ui`. Neither is resolved: the provider
/// templates both itself.
#[derive(Clone, Debug)]
pub struct UiSource {
    /// the step's inline declaration (`Step.ui`), unresolved
    pub ui: Option<JsonValue>,
    /// the step's package params, unresolved
    pub params: JsonValue,
}

/// The request a provider's `fetch` answers: the `ui:fetch` render of the
/// act's ui source, one lazy `ui:data` source (the caller's args ride
/// [`UiContext::args`]), or the terminal close of a rendered surface.
#[derive(Clone, Debug)]
pub enum UiRequest {
    /// `ui:fetch` — render the act's ui source and send the envelope stream.
    Fetch,
    /// `ui:data` — the value of one named data source, request-reply.
    Data { source: String },
    /// The act's end — a dialect with surfaces answers its removal stream
    /// (a2ui: `deleteSurface`) and sends it (`state: completed`).
    Close,
}

/// What a provider renders from: the act's identity, its assignment and its
/// scope, plus the raw [`UiSource`] and the `ui:data` caller's args.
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
    /// the raw ui source: the inline declaration plus the package params
    pub source: UiSource,
    /// the `ui:data` caller's args; empty for fetch and close
    pub args: Vars,
}

/// One installed UI dialect. `fetch` answers the request pipeline (renders
/// *and* sends); `data` answers a lazy source; `close` answers the act's
/// end. Every envelope is provider-native JSON — the kernel never
/// interprets one.
#[async_trait::async_trait]
pub trait UiProvider: Send + Sync {
    /// The registration name — the step's `uses` id routes to it.
    fn name(&self) -> &str;

    /// The JSON Schema a client's decision (`act:complete` / `act:submit`)
    /// must satisfy, derived from the raw [`UiSource`] under the act run's
    /// own resource (`rn` — a stored declaration scoped to a foreign
    /// resource derives no schema, the fetch gate refuses it first) — the
    /// dynamic layout is the contract: the buttons' `action.event.context`
    /// bindings name the submitted keys, the value bindings and literals
    /// name their shapes. The kernel validates the decision payload against
    /// this before anything durable exists; a violating decision is refused
    /// (`400`) and the act keeps waiting, so the submitter corrects the
    /// form. `None` = no opinion (any well-named payload passes).
    async fn schema(&self, _source: &UiSource, _rn: Option<&str>) -> Option<JsonValue> {
        None
    }

    /// The answer for the `request`: a [`UiRequest::Fetch`] renders the
    /// act's ui source and sends the envelopes on the `type: "ui"`
    /// subscription stream (one message per envelope, through
    /// [`crate::Engine::emit_ui`]), then returns the reply metadata — the
    /// envelopes themselves never ride the reply, so every client watching
    /// the act sees the same ordered render. A [`UiRequest::Data`] answers
    /// one lazy source's value (the caller's args ride
    /// [`UiContext::args`]); the value is the reply (A2UI's
    /// `agentFunctionResponse` pairing). A [`UiRequest::Close`] answers the
    /// act's end — a dialect with surfaces sends its removal stream
    /// (a2ui: `deleteSurface`, `state: completed`). A render that produces
    /// nothing must fail instead of answering an empty stream; a source the
    /// provider does not declare does not exist (`NotFound`).
    async fn fetch(&self, ctx: &UiContext, request: UiRequest) -> crate::Result<JsonValue>;

    /// The envelopes the act's end answers with; empty by default. A dialect
    /// with surfaces returns its removal message here (a2ui:
    /// `deleteSurface`); the terminal watcher emits them.
    async fn close(&self, _ctx: &UiContext) -> crate::Result<Vec<JsonValue>> {
        Ok(Vec::new())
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

fn pop_str(options: &mut Vars, key: &str) -> crate::Result<String> {
    options
        .pop::<String>(key)
        .ok_or_else(|| ActError::Action(format!("{key} is required")))
}

/// Whether a resource pattern covers a resource name — the same matcher the
/// delivery gates use (`orders:*` covers `orders:eu`). Public for
/// providers: the fetch gate matches a stored declaration's `rn` against
/// the run's model `rn`.
pub fn resource_matches(pattern: &str, rn: &str) -> bool {
    let is_glob = pattern
        .bytes()
        .any(|b| matches!(b, b'*' | b'?' | b'[' | b'{'));
    if !is_glob {
        return pattern == rn;
    }
    globset::Glob::new(pattern)
        .map(|glob| glob.compile_matcher().is_match(rn))
        .unwrap_or(false)
}

/// The ui data store the `ui:publish`/`ui:get`/`ui:rm` actions answer
/// through: the engine's `ui_datas` collection ([`crate::data::UiData`]),
/// the same store mechanism every collection shares. The kernel checks the
/// action grant and the `rn` scope before dispatching; this type parses the
/// action options and performs the row operation — one entry, shaped like
/// the operations in the action table: the caller's principal, the action
/// name, the raw options — the reply is what the action puts on the wire.
#[derive(Clone)]
pub struct UiAccess {
    store: std::sync::Arc<crate::Store>,
}

impl UiAccess {
    pub fn new(store: std::sync::Arc<crate::Store>) -> Self {
        Self { store }
    }

    pub async fn action(
        &self,
        _principal: &Principal,
        name: &str,
        mut options: Vars,
    ) -> crate::export::actions::Ret {
        use crate::export::actions::Error;
        let ui_data = self.store.ui_data();
        match name {
            crate::acl::ACTION_UI_PUBLISH => {
                let id = options
                    .pop::<String>("id")
                    .ok_or_else(|| Error::Invalid("id is required".to_string()))?;
                let provider = options
                    .pop::<String>("provider")
                    .ok_or_else(|| Error::Invalid("'provider' is required".to_string()))?;
                let name = options.pop::<String>("name").unwrap_or_else(|| id.clone());
                let desc = options.pop::<String>("desc").unwrap_or_default();
                let rn = options.pop::<String>("rn");
                let declaration = options
                    .pop::<JsonValue>("declaration")
                    .ok_or_else(|| Error::Invalid("'declaration' is required".to_string()))?;
                let now = utils::time::time_millis();
                let row = crate::data::UiData {
                    id: id.clone(),
                    name,
                    desc,
                    provider,
                    rn,
                    data: declaration.to_string(),
                    create_time: now,
                    update_time: now,
                    ..Default::default()
                };
                let found = ui_data
                    .find(&id)
                    .await
                    .map_err(|err| Error::Internal(err.to_string()))?;
                match found {
                    // a replace keeps the row's original create time: the
                    // identity is the id, the content is what changed
                    Some(existing) => {
                        ui_data
                            .upsert(&crate::data::UiData {
                                create_time: existing.create_time,
                                ..row
                            })
                            .await
                            .map_err(|err| Error::Internal(err.to_string()))?;
                    }
                    None => {
                        ui_data
                            .create(&row)
                            .await
                            .map_err(|err| Error::Internal(err.to_string()))?;
                    }
                }
                Ok(serde_json::json!({ "id": id, "stored": true }))
            }
            crate::acl::ACTION_UI_GET => {
                let id = options
                    .pop::<String>("id")
                    .ok_or_else(|| Error::Invalid("id is required".to_string()))?;
                let row = ui_data
                    .find(&id)
                    .await
                    .map_err(|err| Error::Internal(err.to_string()))?;
                let Some(row) = row else {
                    return Err(Error::NotFound(format!(
                        "no ui data is stored under '{id}'"
                    )));
                };
                let declaration: JsonValue = serde_json::from_str(&row.data).map_err(|err| {
                    Error::Invalid(format!(
                        "the ui data '{id}' carries a broken declaration: {err}"
                    ))
                })?;
                Ok(serde_json::json!({
                    "id": id,
                    "name": row.name,
                    "desc": row.desc,
                    "provider": row.provider,
                    "rn": row.rn,
                    "declaration": declaration,
                }))
            }
            crate::acl::ACTION_UI_RM => {
                let id = options
                    .pop::<String>("id")
                    .ok_or_else(|| Error::Invalid("id is required".to_string()))?;
                let removed = ui_data
                    .delete(&id)
                    .await
                    .map_err(|err| Error::Internal(err.to_string()))?;
                Ok(serde_json::json!({ "id": id, "removed": removed }))
            }
            other => Err(Error::Invalid(format!(
                "the ui data action '{other}' does not exist"
            ))),
        }
    }
}

/// Whether a caller's resource scope covers `rn` — `None` claims no
/// resource. The same rule a model deploy answers to.
pub(crate) fn covers_rn(principal: &Principal, rn: &Option<String>) -> bool {
    match rn {
        None => true,
        Some(rn) => principal.scope_policy().allows_rn(rn),
    }
}

/// Everything the pipeline needs after the gate: the routed provider and the
/// context it renders from.
pub(crate) struct PreparedUi {
    pub provider: Arc<dyn UiProvider>,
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
    // the durable row carries the declaration, the names and the params —
    // handed over raw: what is a ui source and what is a template in it is
    // the provider's reading, not the kernel's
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
    // the package key is the UI provider name
    let Some(provider_name) = node_data.content.uses() else {
        return Err(ActError::NotFound(format!(
            "the step '{}' declares no uses",
            node_data.id
        )));
    };
    let provider = runtime.ui_registry().get(&provider_name).ok_or_else(|| {
        ActError::NotFound(format!("no ui provider '{provider_name}' is registered"))
    })?;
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
    // the act's scope as its inputs: the merged, public names the provider's
    // templates resolve against, back as values. A string decision input is
    // stored bare (`dev box`) — decode tolerantly instead of dropping the
    // name.
    let scope = crate::scheduler::shell::facts::scope_vars(&snapshot, &task);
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
        source: UiSource {
            ui: node_data.content.ui().cloned(),
            params: node_data.content.params(),
        },
        args,
    };
    Ok(PreparedUi { provider, ctx })
}

/// `ui:fetch { pid, tid }`: the gate, then the provider. The provider
/// renders the act's ui source and sends the envelopes on the `type: "ui"`
/// stream itself; its return value is the action's reply (metadata only).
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
    prepared
        .provider
        .fetch(&prepared.ctx, UiRequest::Fetch)
        .await
}

/// `ui:data { pid, tid, source, args? }`: the gate, then the provider — the
/// same `fetch` entry, the request naming the lazy source. The value rides
/// the reply (A2UI's `agentFunctionResponse` pairing).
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
        args,
    )
    .await?;
    prepared
        .provider
        .fetch(&prepared.ctx, UiRequest::Data { source })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::apply_as;
    use crate::utils::{self, shortid};
    use crate::{
        ActPackage, ActPackageCatalog, ActPackageDefinition, ActRunAs, ChannelOptions, Config,
        Message, MessageState as State, Workflow, testing::FlowFixture,
    };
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

        async fn fetch(&self, _ctx: &UiContext, _request: UiRequest) -> crate::Result<JsonValue> {
            Ok(json!({}))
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

    #[test]
    fn ui_a_missing_payload_key_is_a_caller_error() {
        let mut options = Vars::new().with("pid", "p1");
        assert!(pop_str(&mut options, "tid").is_err());
        assert_eq!(pop_str(&mut options, "pid").unwrap(), "p1");
    }

    // ----- the ui data store actions -----

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_publish_get_rm_round_trip_through_the_sink() {
        let engine = Engine::builder().start().await.unwrap();
        let principal = Principal::unrestricted();

        let reply = apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_PUBLISH,
            Vars::new()
                .with("id", "expense")
                .with("provider", "test.ui.dialect")
                .with("name", "expense form")
                .with("declaration", json!({"components": [{"id": "root"}]})),
        )
        .await
        .unwrap();
        assert_eq!(reply, json!({"id": "expense", "stored": true}));

        let reply = apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_GET,
            Vars::new().with("id", "expense"),
        )
        .await
        .unwrap();
        assert_eq!(reply["name"], "expense form");
        assert_eq!(reply["declaration"]["components"], json!([{"id": "root"}]));
        assert_eq!(reply["rn"], serde_json::Value::Null);

        // a replace keeps the id, swaps the content
        apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_PUBLISH,
            Vars::new()
                .with("id", "expense")
                .with("provider", "test.ui.dialect")
                .with("declaration", json!({"envelopes": []})),
        )
        .await
        .unwrap();
        let reply = apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_GET,
            Vars::new().with("id", "expense"),
        )
        .await
        .unwrap();
        assert_eq!(reply["declaration"]["envelopes"], json!([]));

        // a publish without a declaration is a caller error
        let error = apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_PUBLISH,
            Vars::new()
                .with("id", "no-declaration")
                .with("provider", "test.ui.dialect"),
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("'declaration' is required"),
            "{error:?}"
        );

        // an unknown id is a get NotFound and a rm that removed nothing
        let error = apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_GET,
            Vars::new().with("id", "nope"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, crate::export::actions::Error::NotFound(_)),
            "{error:?}"
        );
        let reply = apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_RM,
            Vars::new().with("id", "expense"),
        )
        .await
        .unwrap();
        assert_eq!(reply, json!({"id": "expense", "removed": true}));
        // a second rm names nothing: the row is gone, and the answer says so
        let error = apply_as(
            &engine,
            &principal,
            crate::acl::ACTION_UI_RM,
            Vars::new().with("id", "expense"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, crate::export::actions::Error::NotFound(_)),
            "{error:?}"
        );
    }

    /// The row's `rn` binds the caller's resource scope: publish with an
    /// `rn` the caller does not govern is refused, and a foreign row cannot
    /// be read, overwritten or removed — the same rule a model deploy
    /// answers to.
    #[tokio::test(flavor = "multi_thread")]
    async fn ui_data_actions_are_bound_by_the_row_resource() {
        let engine = Engine::builder().start().await.unwrap();
        let owner = scoped_principal("owner", &["ui:publish", "ui:get", "ui:rm"], &["orders:*"]);
        let stranger =
            scoped_principal("stranger", &["ui:publish", "ui:get", "ui:rm"], &["other:*"]);

        // the owner publishes into its resource
        let reply = apply_as(
            &engine,
            &owner,
            crate::acl::ACTION_UI_PUBLISH,
            Vars::new()
                .with("id", "orders-form")
                .with("provider", "test.ui.dialect")
                .with("rn", "orders:eu")
                .with("declaration", json!({"components": []})),
        )
        .await
        .unwrap();
        assert_eq!(reply, json!({"id": "orders-form", "stored": true}));

        // claiming a foreign resource is refused at publish time
        let error = apply_as(
            &engine,
            &stranger,
            crate::acl::ACTION_UI_PUBLISH,
            Vars::new()
                .with("id", "foreign")
                .with("provider", "test.ui.dialect")
                .with("rn", "orders:eu")
                .with("declaration", json!({})),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(error, crate::export::actions::Error::Denied(_)),
            "{error:?}"
        );

        // the row cannot be read, overwritten or removed outside its resource
        for action in [
            crate::acl::ACTION_UI_GET,
            crate::acl::ACTION_UI_PUBLISH,
            crate::acl::ACTION_UI_RM,
        ] {
            let mut options = Vars::new().with("id", "orders-form");
            if action == crate::acl::ACTION_UI_PUBLISH {
                options.set("declaration", json!({"components": []}));
            }
            let error = apply_as(&engine, &stranger, action, options)
                .await
                .unwrap_err();
            assert!(
                matches!(error, crate::export::actions::Error::Denied(_)),
                "{action}: {error:?}"
            );
        }

        // the owner reads and removes its own row
        let reply = apply_as(
            &engine,
            &owner,
            crate::acl::ACTION_UI_GET,
            Vars::new().with("id", "orders-form"),
        )
        .await
        .unwrap();
        assert_eq!(reply["rn"], "orders:eu");
        let reply = apply_as(
            &engine,
            &owner,
            crate::acl::ACTION_UI_RM,
            Vars::new().with("id", "orders-form"),
        )
        .await
        .unwrap();
        assert_eq!(reply, json!({"id": "orders-form", "removed": true}));
    }

    // ----- pipeline on a live engine -----

    /// The scripted provider stands in for the plugin: its `fetch` wraps the
    /// envelopes into `type: "ui"` messages and sends them through the
    /// engine, exactly the way `acts-plugin-ui` does — the kernel under test
    /// is the gate and the delivery machinery around that.
    struct ScriptedProvider {
        engine: Engine,
        envelopes: Vec<JsonValue>,
    }

    #[async_trait::async_trait]
    impl UiProvider for ScriptedProvider {
        fn name(&self) -> &str {
            TEST_PACKAGE
        }

        async fn fetch(&self, ctx: &UiContext, request: UiRequest) -> crate::Result<JsonValue> {
            match request {
                UiRequest::Fetch => {
                    let messages = ui_messages(ctx, self.name(), &self.envelopes);
                    let count = messages.len();
                    self.engine.emit_ui(&messages);
                    Ok(json!({
                        "provider": self.name(),
                        "surfaceId": format!("{}/{}", ctx.pid, ctx.tid),
                        "envelopes": count,
                    }))
                }
                UiRequest::Data { source } => {
                    if source != "items" {
                        return Err(ActError::NotFound(format!("no source '{source}'")));
                    }
                    Ok(json!({
                        "value": {
                            "parent": ctx.args.get::<String>("parent").unwrap_or_default(),
                        }
                    }))
                }
                UiRequest::Close => Ok(json!({ "closed": true })),
            }
        }
    }

    /// The plugin's wire shape in miniature: one message per envelope, the
    /// routing facts and the `options` glob map on `inputs`. (The real
    /// builder lives in `acts-plugin-ui`; the kernel tests only need
    /// messages that route.)
    fn ui_messages(ctx: &UiContext, provider: &str, envelopes: &[JsonValue]) -> Vec<Message> {
        let surface = format!("{}/{}", ctx.pid, ctx.tid);
        envelopes
            .iter()
            .map(|envelope| {
                let mut message = Message {
                    id: shortid(),
                    r#type: MESSAGE_TYPE.to_string(),
                    name: "render".to_string(),
                    pid: ctx.pid.clone(),
                    tid: ctx.tid.clone(),
                    nid: ctx.nid.clone(),
                    mid: ctx.mid.clone(),
                    state: State::Created,
                    timestamp: utils::time::timestamp(),
                    rn: ctx.rn.clone(),
                    owner: ctx.owner.clone(),
                    assignee: ctx.assignee.clone(),
                    ..Default::default()
                };
                message.inputs.set("provider", provider);
                message.inputs.set("surfaceId", surface.as_str());
                message.inputs.set("ui", envelope.clone());
                message
                    .inputs
                    .set("options", json!({ "pid": ctx.pid, "tid": ctx.tid }));
                message
            })
            .collect()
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
                engine: engine.clone(),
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
            seen.push(message.inputs.get::<JsonValue>("ui").unwrap());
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

    /// A principal with its own action grants and its own resource scope —
    /// the shape a real ACL account has.
    fn scoped_principal(name: &str, allow: &[&str], patterns: &[&str]) -> crate::Principal {
        crate::Principal::from_policy(&crate::UserPolicy {
            name: name.to_string(),
            enabled: true,
            allow: allow.iter().map(|a| a.to_string()).collect(),
            deny: Vec::new(),
            patterns: patterns.iter().map(|p| (*p).to_string()).collect(),
            context: Default::default(),
        })
        .unwrap()
    }

    fn scoped_policy(name: &str, patterns: &[&str]) -> crate::Principal {
        scoped_principal(name, &[], patterns)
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
                engine: engine.clone(),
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
        let envelope: JsonValue = message.inputs.get("ui").unwrap();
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
                engine: engine.clone(),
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
    async fn ui_an_unregistered_provider_is_not_found() {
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
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_a_settled_act_answers_conflict() {
        let (fixture, pid, tid) = waiting_fixture().await;
        let engine = fixture.engine();
        engine
            .register_ui(Arc::new(ScriptedProvider {
                engine: engine.clone(),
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

    /// The context the gate assembles is the provider's whole world: the raw
    /// source (unresolved — the `${{ }}` stays), the decoded scope inputs,
    /// the delivery facts and the caller's args.
    #[tokio::test(flavor = "multi_thread")]
    async fn ui_data_answers_the_lazy_source_and_the_context_sees_the_scope() {
        let (fixture, pid, tid) = waiting_fixture().await;
        let engine = fixture.engine();
        let principal = Principal::unrestricted();

        type Captured =
            Arc<std::sync::Mutex<Option<(JsonValue, JsonValue, Option<String>, Option<i64>)>>>;
        let seen: Captured = Arc::default();
        struct Capture(Captured);
        #[async_trait::async_trait]
        impl UiProvider for Capture {
            fn name(&self) -> &str {
                TEST_PACKAGE
            }
            async fn fetch(&self, ctx: &UiContext, request: UiRequest) -> crate::Result<JsonValue> {
                match request {
                    UiRequest::Fetch => {
                        *self.0.lock().unwrap() = Some((
                            ctx.source.ui.clone().unwrap(),
                            ctx.source.params.clone(),
                            ctx.owner.clone(),
                            ctx.inputs.get::<i64>("amount"),
                        ));
                        Ok(json!({}))
                    }
                    UiRequest::Data { source } => {
                        if source != "items" {
                            return Err(ActError::NotFound(format!("no source '{source}'")));
                        }
                        Ok(json!({
                            "value": {
                                "parent": ctx.args.get::<String>("parent").unwrap_or_default(),
                            }
                        }))
                    }
                    UiRequest::Close => Ok(json!({ "closed": true })),
                }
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
        let (ui, params, owner, amount) = seen.lock().unwrap().clone().unwrap();
        // raw: the declaration reaches the provider exactly as the model
        // wrote it — templating is the provider's job
        assert_eq!(ui["dataModel"]["amount"], json!("${{ amount }}"));
        assert_eq!(params, json!({}));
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
}
