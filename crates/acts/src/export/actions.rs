//! Shared message-action dispatch for transport plugins and engine embedders.
//!
//! Every inbound channel message is a `name` plus a `Vars` payload. This
//! module maps the name to the matching engine operation (process/model/act/
//! msg/evt/snapshot) and returns the JSON-serialized result. Transport plugins
//! (`acts-plugin-grpc`, `acts-plugin-nats`, `acts-plugin-web`) authenticate the
//! request into a [`crate::Principal`] and call [`apply_as`]; [`apply`] is the
//! anonymous in-process entry. Every transport speaks one action set and the
//! table is maintained in a single place.
//!
//! Error kinds map to transport semantics:
//! - [`Error::NotFound`] — unknown action name (`not found`)
//! - [`Error::Invalid`] — malformed/missing payload fields (`invalid argument`)
//! - [`Error::Unauthenticated`] — no credential, or one selecting no role
//! - [`Error::Denied`] — a credential without the right for this action/scope
//! - [`Error::Internal`] — engine/store failure (`internal error`)

use crate::{ChannelOptions, Engine, Vars, Workflow};
use serde_json::{Value as JsonValue, json};
use std::fmt;

/// Action dispatch failure.
#[derive(Debug)]
pub enum Error {
    /// The name the caller addressed resolves to nothing: an unknown action,
    /// an unknown user, a missing entity id.
    NotFound(String),
    /// Malformed or missing payload fields.
    Invalid(String),
    /// Engine/store failure.
    Internal(String),
    /// No token, or a token that selects no role, under an enabled ACL.
    Unauthenticated(String),
    /// Authenticated caller without the right to run the action (or to name
    /// the secure-variable provider it targets).
    Denied(String),
    /// The row the caller read moved before its conditional write landed —
    /// re-read and retry. Transports answer 409 / `aborted`.
    Conflict(String),
    /// An ingress admission bound refused the dispatch (the engine-wide or
    /// the action's inflight cap, parse pressure). Transports answer 429 /
    /// `resource_exhausted`.
    ResourceExhausted(String),
    /// The engine cannot take work right now (shutting down, or the
    /// database lease was lost). Transports answer 503 / `unavailable`.
    Unavailable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(msg) => write!(f, "not found: {msg}"),
            Error::Invalid(msg) => f.write_str(msg),
            Error::Internal(msg) => f.write_str(msg),
            Error::Unauthenticated(msg) => write!(f, "unauthenticated: {msg}"),
            Error::Denied(msg) => write!(f, "permission denied: {msg}"),
            Error::Conflict(msg) => write!(f, "conflict: {msg}"),
            Error::ResourceExhausted(msg) => write!(f, "resource exhausted: {msg}"),
            Error::Unavailable(msg) => write!(f, "unavailable: {msg}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Ret = std::result::Result<JsonValue, Error>;

/// Serialize an already-resolved engine result into its wire value.
///
/// An ACL refusal keeps its kind: a caller with no credential and a caller
/// without the right are different answers, and a transport must be able to
/// say which one it is.
fn value<T: serde::Serialize>(r: crate::Result<T>) -> Ret {
    match r {
        Ok(value) => serde_json::to_value(value).map_err(|e| Error::Internal(e.to_string())),
        Err(crate::ActError::Unauthenticated(msg)) => Err(Error::Unauthenticated(msg)),
        Err(crate::ActError::Denied(msg)) => Err(Error::Denied(msg)),
        // The entity the caller named does not exist: its id, its refusal.
        Err(crate::ActError::NotFound(msg)) => Err(Error::NotFound(msg)),
        // A settled act (its `ui:fetch` arrived too late) keeps its kind: the
        // caller re-reads the act instead of retrying the render.
        Err(crate::ActError::Conflict(msg)) => Err(Error::Conflict(msg)),
        // A caller-correctable payload problem (a missing `uses`, an empty
        // pid): the same mapping the ACL management calls use.
        Err(crate::ActError::Action(msg)) => Err(Error::Invalid(msg)),
        // The scheduler (or the store writer behind it) is at capacity: the
        // durable work stays queued, the caller retries — this is load, not
        // a failure.
        Err(crate::ActError::QueueFull) => Err(Error::ResourceExhausted(
            "scheduler queue is full".to_string(),
        )),
        Err(crate::ActError::Shutdown) => {
            Err(Error::Unavailable("scheduler is shutting down".to_string()))
        }
        Err(crate::ActError::LeaseLost) => Err(Error::Unavailable(
            "database lease lost: this instance no longer owns the database".to_string(),
        )),
        Err(e) => Err(Error::Internal(e.to_string())),
    }
}

/// Map a unit engine result to the action protocol's `true` value.
#[cfg(test)]
fn unit_ok(r: crate::Result<()>) -> Ret {
    value(r.map(|_| json!(true)))
}

fn pop(options: &mut Vars, key: &str) -> std::result::Result<String, Error> {
    options
        .pop::<String>(key)
        .ok_or_else(|| Error::Invalid(format!("{key} is required")))
}

/// Map an ACL refusal onto the action protocol's error kinds, so every
/// transport answers "no credential" and "wrong credential" distinctly.
pub(crate) fn deny(err: crate::AclError) -> Error {
    match err {
        crate::AclError::Unauthenticated(msg) => Error::Unauthenticated(msg),
        crate::AclError::Denied(msg) => Error::Denied(msg),
    }
}

/// Map an engine error out of an ACL management call (`acl:setuser` and
/// friends) onto the action protocol: a bad rule is the caller's input, a
/// store failure is ours.
fn acl_error(err: crate::ActError) -> Error {
    match err {
        crate::ActError::Config(msg)
        | crate::ActError::Convert(msg)
        | crate::ActError::Model(msg)
        | crate::ActError::Action(msg) => Error::Invalid(msg),
        crate::ActError::Unauthenticated(msg) => Error::Unauthenticated(msg),
        crate::ActError::Denied(msg) => Error::Denied(msg),
        crate::ActError::NotFound(msg) => Error::NotFound(msg),
        crate::ActError::Conflict(msg) => Error::Conflict(msg),
        crate::ActError::QueueFull => {
            Error::ResourceExhausted("scheduler queue is full".to_string())
        }
        crate::ActError::Shutdown => Error::Unavailable("scheduler is shutting down".to_string()),
        crate::ActError::LeaseLost => Error::Unavailable(
            "database lease lost: this instance no longer owns the database".to_string(),
        ),
        other => Error::Internal(other.to_string()),
    }
}

/// Apply a channel message action as an anonymous in-process caller.
///
/// The caller resolves to the `anonymous` principal, which holds no grant —
/// an embedder that never carries a session token cannot sidestep the
/// transport checks; it is held to exactly what an unauthenticated transport
/// caller is (the three credential-carrying auth actions and `acl:whoami`
/// aside).
pub async fn apply(engine: &Engine, name: &str, options: Vars) -> Ret {
    let principal = engine.anonymous();
    apply_as(engine, &principal, name, options).await
}

/// Apply a channel message action on behalf of an authenticated principal.
///
/// `name` selects the operation; `options` is the payload. On success the
/// returned value serializes exactly like the old gRPC `Message.data`.
///
/// The action itself is checked against the principal before anything runs;
/// the operations that reach the executor are checked once more there, so an
/// embedder calling [`Engine::executor`] directly is held to the same policy
/// this table applies — see [`crate::acl`].
pub async fn apply_as(
    engine: &Engine,
    principal: &crate::Principal,
    name: &str,
    mut options: Vars,
) -> Ret {
    // `acl:whoami` is answered for the anonymous caller too (with
    // `"authenticated": false`): the identity probe reveals nothing and is
    // what lets a client greet before it logs in.
    if name == crate::acl::ACTION_WHOAMI {
        return Ok(principal.to_value());
    }
    // `ping` is the transport liveness probe: it answers for the anonymous
    // caller and needs no grant, like `acl:whoami`. An invalid credential is
    // still refused by the transport before dispatch; a client uses the probe
    // to detect a restarted server and whether its session still resolves.
    if name == crate::acl::ACTION_PING {
        return Ok(json!({
            "pong": true,
            "version": crate::VERSION,
            "timestamp": crate::utils::time::time_millis(),
        }));
    }
    // `acl:login`, `acl:refresh` and `acl:logout` carry their own credential
    // and are the only other operations reachable without one.
    if name == crate::acl::ACTION_LOGIN {
        let user = options.get::<String>("user").unwrap_or_default();
        let password = options.get::<String>("password").unwrap_or_default();
        let tokens = engine.acl().login(&user, &password).await.map_err(deny)?;
        return serde_json::to_value(tokens).map_err(|e| Error::Internal(e.to_string()));
    }
    if name == crate::acl::ACTION_REFRESH {
        let refresh_token = options.get::<String>("refresh_token").unwrap_or_default();
        let tokens = engine.acl().refresh(&refresh_token).await.map_err(deny)?;
        return serde_json::to_value(tokens).map_err(|e| Error::Internal(e.to_string()));
    }
    // `acl:logout` revokes the session its own token belongs to: knowing the
    // token is the credential, so it needs no separate grant.
    if name == crate::acl::ACTION_LOGOUT {
        let token = options.get::<String>("token").unwrap_or_default();
        let done = engine.acl().logout(&token).await.map_err(acl_error)?;
        return Ok(json!(done));
    }
    // `acl:setuser`, `acl:deluser`, `acl:getuser`, `acl:users` are admin
    // operations like any other: the action check below decides.
    // The initial-state exception: an account that still answers the default
    // password may change that password and nothing else — every other
    // action is refused until it does, and the change forces a fresh login.
    let must_change =
        principal.is_authenticated() && engine.acl().password_change_required(principal.subject());
    if must_change {
        let changes_own_password = name == crate::acl::ACTION_SETUSER
            && options.get::<crate::UserSpec>("user").is_some_and(|spec| {
                spec.name.trim() == principal.subject() && !spec.add_passwords.is_empty()
            });
        if !changes_own_password {
            return Err(deny(crate::AclError::Denied(
                "the account still uses its initial password: change it first \
                 (acl:setuser naming yourself with a new password), then log in again"
                    .to_string(),
            )));
        }
    } else {
        // The action check for the operations the executor does not own: the
        // snapshot data plane (checked here) and `msg:sub` (which answers a
        // channel key rather than touching the engine). Every operation that
        // does go through the executor is checked again there, against the
        // same principal — one policy, enforced at each entry point, so a
        // caller that reaches the executor directly is held to exactly what
        // this table would grant it.
        //
        // `ui:fetch`/`ui:data` gate themselves (`crate::ui::prepare`): an
        // explicit grant is one way in, being the act's owner or active
        // delegatee is the other — neither implies the other, so the global
        // grant check alone would wrongly refuse an owner without grants.
        // Every other `ui:*` action (`ui:publish`/`ui:get`/`ui:rm`) is a
        // plain control-plane action the global check covers. With the `ui`
        // feature compiled out, the whole `ui:` namespace answers the same
        // explicit refusal below — never a bare denial. The assignment
        // actions do the same when the `assign` feature is compiled out:
        // the refusal below names the missing build, not a policy verdict.
        #[cfg(feature = "ui")]
        let self_gated = name == crate::acl::ACTION_UI_FETCH || name == crate::acl::ACTION_UI_DATA;
        #[cfg(not(feature = "ui"))]
        let self_gated = name.starts_with("ui:");
        #[cfg(not(feature = "assign"))]
        let assign_gated = matches!(
            name,
            "act:transfer" | "act:delegate" | "act:undelegate" | "act:remind"
        );
        #[cfg(feature = "assign")]
        let assign_gated = false;
        if !self_gated && !assign_gated {
            crate::acl::check_action(principal, name).map_err(deny)?;
        }
    }

    let executor = engine.executor(principal);
    match name {
        // system — the engine's own status answer. Reads nothing of the
        // callers' work, so the grant check above is all it needs.
        "sys:status" => value(crate::export::status::collect(engine).await),
        "act:push" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().push(&pid, &tid, options).await)
        }
        "act:remove" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().remove(&pid, &tid, options).await)
        }
        // The declared-UI request pipeline (`crate::ui`): its own gate, its
        // own provider routing, no executor handle.
        #[cfg(feature = "ui")]
        name if name == crate::acl::ACTION_UI_FETCH => {
            value(crate::ui::fetch(engine, principal, options).await)
        }
        #[cfg(feature = "ui")]
        name if name == crate::acl::ACTION_UI_DATA => {
            value(crate::ui::data(engine, principal, options).await)
        }
        // The ui data store actions: control plane, governed by the ACL
        // like every other action — the executor checks the grant again and
        // binds the caller to the row's `rn` scope.
        #[cfg(feature = "ui")]
        name if name == crate::acl::ACTION_UI_PUBLISH
            || name == crate::acl::ACTION_UI_GET
            || name == crate::acl::ACTION_UI_RM =>
        {
            executor.ui().action(principal, name, options).await
        }
        // The `ui` feature is compiled out: everything under `ui:` answers
        // the same explicit refusal — a caller (the CLI, a channel client)
        // must be told the engine carries no ui at all, not that it was
        // denied.
        #[cfg(not(feature = "ui"))]
        name if name.starts_with("ui:") => Err(Error::Invalid(format!(
            "the action '{name}' needs the ui feature, which this engine was not \
             built with (rebuild with the 'ui' feature of the acts crate)"
        ))),
        "act:submit" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().submit(&pid, &tid, options).await)
        }
        "act:complete" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().complete(&pid, &tid, options).await)
        }
        "act:abort" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().abort(&pid, &tid, options).await)
        }
        "act:cancel" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().cancel(&pid, &tid, options).await)
        }
        "act:back" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().back(&pid, &tid, options).await)
        }
        "act:skip" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().skip(&pid, &tid, options).await)
        }
        "act:error" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().fail(&pid, &tid, options).await)
        }
        // The assignment actions live behind the `assign` feature, like the
        // `ui:*`/`snap:*` namespaces: with it compiled out, each answers the
        // same explicit refusal — a caller (the CLI, a channel client) must
        // be told the engine carries no assignment surface at all, not that
        // it was denied.
        #[cfg(feature = "assign")]
        "act:transfer" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            let to = pop(&mut options, "to")?;
            options.set("to", to);
            value(executor.act().transfer(&pid, &tid, options).await)
        }
        #[cfg(feature = "assign")]
        "act:delegate" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            let delegatee = pop(&mut options, "delegatee")?;
            options.set("delegatee", delegatee);
            value(executor.act().delegate(&pid, &tid, options).await)
        }
        #[cfg(feature = "assign")]
        "act:undelegate" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().undelegate(&pid, &tid, options).await)
        }
        #[cfg(feature = "assign")]
        "act:remind" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.act().remind(&pid, &tid, options).await)
        }
        #[cfg(not(feature = "assign"))]
        name if matches!(
            name,
            "act:transfer" | "act:delegate" | "act:undelegate" | "act:remind"
        ) =>
        {
            Err(Error::Invalid(format!(
                "the action '{name}' needs the assign feature, which this engine was not \
                 built with (rebuild with the 'assign' feature of the acts crate)"
            )))
        }
        // model
        "model:ls" => {
            let query = options
                .get::<crate::query::Query>("query")
                .unwrap_or_else(|| crate::query::Query::new().limit(100));
            value(executor.model().list(&query).await)
        }
        "model:rm" => {
            let id = pop(&mut options, "id")?;
            value(executor.model().rm(&id).await)
        }
        "model:get" => {
            let id = pop(&mut options, "id")?;
            let fmt = options.get::<String>("fmt").unwrap_or("text".to_string());
            value(executor.model().get(&id, &fmt).await)
        }
        "model:graph" => {
            let id = pop(&mut options, "id")?;
            value(executor.model().graph(&id).await)
        }
        "model:deploy" => {
            let model_text = options
                .get::<String>("model")
                .ok_or_else(|| Error::Invalid("model is required".to_string()))?;
            let mut model =
                Workflow::from_yml(&model_text).map_err(|e| Error::Invalid(e.to_string()))?;
            if let Some(mid) = options.get::<String>("mid") {
                model.set_id(&mid);
            }
            let view = options.get::<JsonValue>("view");
            // the model text came from this request, so a model that fails
            // validation is the caller's input, not a server fault
            match executor.model().deploy(&model, view.as_ref()).await {
                Err(crate::ActError::Model(msg)) => Err(Error::Invalid(msg)),
                other => value(other),
            }
        }
        // package
        "pack:ls" => {
            let query = options
                .get::<crate::query::Query>("query")
                .unwrap_or_else(|| crate::query::Query::new().limit(100));
            value(executor.pack().list(&query).await)
        }
        "pack:get" => {
            let id = pop(&mut options, "id")?;
            value(executor.pack().get(&id).await)
        }
        "pack:publish" => {
            let id = options
                .get::<String>("id")
                .ok_or_else(|| Error::Invalid("package 'id' is required".to_string()))?;
            let pack_name = options.get::<String>("name").unwrap_or_default();
            let desc = options.get::<String>("desc").unwrap_or_default();
            let icon = options.get::<String>("icon").unwrap_or_default();
            let doc = options.get::<String>("doc").unwrap_or_default();
            let version = options.get::<String>("version").unwrap_or_default();
            let schema = options
                .get::<serde_json::Value>("schema")
                .unwrap_or_default();
            let pack_options = options
                .get::<Option<serde_json::Value>>("options")
                .unwrap_or_default();
            let run_as = options.get::<String>("run_as").unwrap_or_default();
            let resources = options
                .get::<Vec<crate::ActResource>>("resources")
                .unwrap_or_default();
            let catalog = options.get::<String>("catalog").unwrap_or_default();
            let pack = crate::data::Package {
                id,
                name: pack_name,
                desc,
                icon,
                doc,
                version,
                schema: schema.to_string(),
                options: pack_options.map(|v| v.to_string()),
                run_as: std::str::FromStr::from_str(&run_as)
                    .map_err(|_err| Error::Invalid("package 'run_as' is invalid".to_string()))?,
                resources: serde_json::to_string(&resources)
                    .map_err(|e| Error::Internal(e.to_string()))?,
                catalog: std::str::FromStr::from_str(&catalog)
                    .map_err(|_err| Error::Invalid("package 'catalog' is invalid".to_string()))?,
                ..Default::default()
            };
            value(executor.pack().publish(&pack).await)
        }
        "pack:rm" => {
            let id = pop(&mut options, "id")?;
            value(executor.pack().rm(&id).await)
        }
        // proc
        "proc:start" => {
            let id = pop(&mut options, "id")?;
            // The executor seals this caller's authority into the run it
            // starts — the owner context it may read (provider/token) and the workdir root
            // its directory is made under — and the scheduler re-checks that
            // authority at every seal. Nothing about either comes from the
            // request body.
            value(executor.proc().start(&id, options).await)
        }
        "proc:start_from_model" => {
            let fmt = pop(&mut options, "fmt")?;
            let model = pop(&mut options, "model")?;
            value(
                executor
                    .proc()
                    .start_from_model(&model, &fmt, options)
                    .await,
            )
        }
        "proc:ls" => {
            let query = options
                .get::<crate::query::Query>("query")
                .unwrap_or_else(|| crate::query::Query::new().limit(100));
            value(executor.proc().list(&query).await)
        }
        "proc:get" => {
            let pid = pop(&mut options, "pid")?;
            value(executor.proc().get(&pid).await)
        }
        "proc:graph" => {
            let pid = pop(&mut options, "pid")?;
            value(executor.proc().graph(&pid).await)
        }
        // task
        "task:ls" => {
            let query = options
                .get::<crate::query::Query>("query")
                .unwrap_or_else(|| crate::query::Query::new().limit(100));
            value(executor.task().list(&query).await)
        }
        "task:get" => {
            let pid = pop(&mut options, "pid")?;
            let tid = pop(&mut options, "tid")?;
            value(executor.task().get(&pid, &tid).await)
        }
        // msg
        #[cfg(feature = "delivery")]
        "msg:ls" => {
            let query = options
                .get::<crate::query::Query>("query")
                .unwrap_or_else(|| crate::query::Query::new().limit(100));
            value(executor.msg().list(&query).await)
        }
        #[cfg(feature = "delivery")]
        "msg:get" => {
            let id = pop(&mut options, "id")?;
            value(executor.msg().get(&id).await)
        }
        // The persisted subscription channels: what a caller registered
        // (`msg:sub`), the filters it carries and when it was last seen —
        // the read side of the durable subscription (`msg chans`/`msg chan`
        // over the CLI).
        #[cfg(feature = "delivery")]
        "msg:channels" => {
            let query = options
                .get::<crate::query::Query>("query")
                .unwrap_or_else(|| crate::query::Query::new().limit(100));
            value(executor.msg().channels(&query).await)
        }
        #[cfg(feature = "delivery")]
        "msg:channel" => {
            let id = pop(&mut options, "id")?;
            value(executor.msg().channel(&id).await)
        }
        // Opening a subscription is an action like any other: the transport
        // hands the client id it received to this arm and uses the key it
        // answers with, so the checked path and the channel key cannot drift
        // apart — and `msg:unsub` composes the same key from the same id.
        crate::acl::ACTION_SUBSCRIBE => {
            let client_id = options.get::<String>("client_id").unwrap_or_default();
            Ok(JsonValue::String(ChannelOptions::subscription_id(
                principal.subject(),
                &client_id,
            )))
        }
        #[cfg(feature = "delivery")]
        "msg:ack" => {
            let id = pop(&mut options, "id")?;
            value(executor.msg().ack(&id).await)
        }
        // Re-sending is split by scope: `msg:redo` re-sends one error
        // delivery to its channel, `msg:redo_all` re-sends every error
        // delivery (the retry timer carries them out).
        #[cfg(feature = "delivery")]
        "msg:redo" => {
            let id = pop(&mut options, "id")?;
            value(executor.msg().redo(&id).await)
        }
        #[cfg(feature = "delivery")]
        "msg:redo_all" => value(executor.msg().redo_all().await),
        #[cfg(feature = "delivery")]
        "msg:clear" => {
            if let Some(id) = options.get::<String>("id") {
                // clear one error delivery
                value(executor.msg().clear_delivery(&id).await)
            } else {
                let pid = options.get::<String>("pid");
                value(executor.msg().clear(pid).await)
            }
        }
        #[cfg(feature = "delivery")]
        "msg:rm" => {
            let id = pop(&mut options, "id")?;
            value(executor.msg().rm(&id).await)
        }
        #[cfg(feature = "delivery")]
        "msg:unsub" => {
            let client_id = pop(&mut options, "client_id")?;
            // The channel key carries the subscriber's subject, so a caller
            // only names a channel in its own namespace.
            let chan_id = ChannelOptions::subscription_id(principal.subject(), &client_id);
            value(executor.msg().unsub(&chan_id).await)
        }
        // The `delivery` feature is compiled out: every delivery-backed
        // `msg:` action answers the same explicit refusal — a caller (the
        // CLI, a channel client) must be told the engine stores no
        // deliveries at all, not that the action was unknown. `msg:sub`
        // stays: composing a subscription key needs no stored delivery.
        #[cfg(not(feature = "delivery"))]
        name if name.starts_with("msg:") && name != crate::acl::ACTION_SUBSCRIBE => {
            Err(Error::Invalid(format!(
                "the action '{name}' needs the delivery feature, which this engine was not \
                 built with (rebuild with the 'delivery' feature of the acts crate)"
            )))
        }
        // event
        "evt:ls" => {
            let query = options
                .get::<crate::query::Query>("query")
                .unwrap_or_else(|| crate::query::Query::new().limit(100));
            value(executor.evt().list(&query).await)
        }
        "evt:get" => {
            let id = pop(&mut options, "id")?;
            value(executor.evt().get(&id).await)
        }
        "evt:start" => {
            let id = pop(&mut options, "id")?;
            let params = options.get::<JsonValue>("params").unwrap_or_default();
            // Firing a trigger is an action like any other, and the run it
            // starts carries this caller's authority: whoever may fire the
            // trigger decides which resources and provider context the run
            // carries, exactly as a `proc:start` does.
            value(executor.evt().start(&id, &params).await)
        }
        // secure variables — registrations are control plane, the reply is
        // the provider's data-plane answer
        #[cfg(feature = "snap")]
        "snap:add" => {
            let spec = crate::SnapProviderSpec::from_vars(&mut options).map_err(acl_error)?;
            engine
                .register_snap(spec)
                .await
                .map(|_| json!(true))
                .map_err(acl_error)
        }
        #[cfg(feature = "snap")]
        "snap:rm" => {
            let provider = pop(&mut options, "provider")?;
            let secret = pop(&mut options, "secret")?;
            engine
                .remove_snap(&provider, &secret)
                .await
                .map(|_| json!(true))
                .map_err(acl_error)
        }
        // The answer to a secure-variable fetch. The request id is the
        // correlation; a replying principal whose own context names another
        // provider cannot serve it. No value is stored: the waiting
        // evaluation receives the data and seals it for itself.
        #[cfg(feature = "snap")]
        "snap:reply" => {
            let req_id = pop(&mut options, "req_id")?;
            let data = options
                .pop::<Vars>("data")
                .ok_or_else(|| Error::Invalid("data is required".to_string()))?;
            let answered_by = principal.context().get("provider").map(String::as_str);
            // A caller whose context names no provider cannot answer a
            // fetch, unless it is the engine's own unrestricted caller.
            if answered_by.is_none() && !principal.is_unrestricted() {
                return Ok(json!(false));
            }
            let resolved = engine
                .runtime()
                .fetch_registry()
                .resolve(&req_id, answered_by, data);
            tracing::debug!(req_id, resolved, "snap fetch replied");
            Ok(json!(resolved))
        }
        // The registrations, or one provider's registration. The secret hash
        // is never answered.
        #[cfg(feature = "snap")]
        "snap:ls" => {
            let only = options.get::<String>("provider");
            let rows: Vec<JsonValue> = engine
                .runtime()
                .snap_registry()
                .list()
                .into_iter()
                .filter(|row| only.as_deref().is_none_or(|name| row.provider == name))
                .map(|row| {
                    json!({
                        "provider": row.provider,
                        "vars": row.vars,
                        "timeout_ms": row.timeout_ms,
                        "on_missing": match row.on_missing {
                            crate::MissingParamAction::Skip => "skip",
                            crate::MissingParamAction::Error => "error",
                        },
                    })
                })
                .collect();
            Ok(JsonValue::Array(rows))
        }
        // The `snap` feature is compiled out: everything under `snap:` answers
        // the same explicit refusal — a caller (the CLI, a channel client,
        // the snap-provider example) must be told the engine carries no
        // secure variables at all, not that it was denied.
        #[cfg(not(feature = "snap"))]
        name if name.starts_with("snap:") => Err(Error::Invalid(format!(
            "the action '{name}' needs the snap feature, which this engine was not \
             built with (rebuild with the 'snap' feature of the acts crate)"
        ))),
        // access control — users and sessions are the store's, managed here
        name if name == crate::acl::ACTION_SETUSER => {
            let spec = options
                .pop::<crate::UserSpec>("user")
                .ok_or_else(|| Error::Invalid("user is required".to_string()))?;
            engine.acl().set_user(&spec).await.map_err(acl_error)?;
            Ok(json!(true))
        }
        name if name == crate::acl::ACTION_DELUSER => {
            let user = pop(&mut options, "user")?;
            engine.acl().del_user(&user).await.map_err(acl_error)?;
            Ok(json!(true))
        }
        name if name == crate::acl::ACTION_LOGOUT_USER => {
            let user = pop(&mut options, "user")?;
            if !engine.acl().logout_user(&user).await.map_err(acl_error)? {
                return Err(Error::NotFound(format!("user '{user}' not found")));
            }
            Ok(json!(true))
        }
        name if name == crate::acl::ACTION_DISABLE_USER => {
            let user = pop(&mut options, "user")?;
            if !engine
                .acl()
                .set_user_enabled(&user, false)
                .await
                .map_err(acl_error)?
            {
                return Err(Error::NotFound(format!("user '{user}' not found")));
            }
            Ok(json!(true))
        }
        name if name == crate::acl::ACTION_ENABLE_USER => {
            let user = pop(&mut options, "user")?;
            if !engine
                .acl()
                .set_user_enabled(&user, true)
                .await
                .map_err(acl_error)?
            {
                return Err(Error::NotFound(format!("user '{user}' not found")));
            }
            Ok(json!(true))
        }
        name if name == crate::acl::ACTION_GETUSER => {
            let user = pop(&mut options, "user")?;
            engine
                .acl()
                .get_user(&user)
                .await
                .ok_or_else(|| Error::NotFound(format!("user '{user}' not found")))
        }
        name if name == crate::acl::ACTION_USERS => Ok(json!(engine.acl().user_names().await)),
        _ => Err(Error::NotFound(name.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::consts;

    /// An ACL whose one user is stuck in the initial state: the token
    /// authenticates, but the password still has to change.
    #[derive(Debug)]
    struct MustChangeAcl;

    #[async_trait::async_trait]
    impl crate::AccessControl for MustChangeAcl {
        async fn load(&self, _store: std::sync::Arc<crate::Store>) -> crate::Result<()> {
            Ok(())
        }

        fn enabled(&self) -> bool {
            true
        }

        fn password_change_required(&self, subject: &str) -> bool {
            subject == "u1"
        }

        fn authenticate(
            &self,
            token: Option<&str>,
        ) -> std::result::Result<crate::Principal, crate::AclError> {
            if token == Some("u1-token") {
                return Ok(principal(&user("u1", &["model:ls", "acl:setuser"])));
            }
            Ok(crate::Principal::anonymous())
        }

        async fn login(
            &self,
            _user: &str,
            _password: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            Err(crate::AclError::Denied("test acl".to_string()))
        }

        async fn refresh(
            &self,
            _refresh_token: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            Err(crate::AclError::Denied("test acl".to_string()))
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
            vec!["u1".to_string()]
        }

        async fn get_user(&self, _name: &str) -> Option<serde_json::Value> {
            None
        }
    }

    /// The initial-state gate: a logged-in account that still answers the
    /// default password may change that password and do nothing else.
    #[tokio::test]
    async fn an_initial_state_account_can_only_change_its_own_password() {
        let engine = crate::Engine::builder()
            .set_acl(std::sync::Arc::new(MustChangeAcl))
            .start()
            .await
            .unwrap();
        let principal = engine.acl().authenticate(Some("u1-token")).unwrap();
        assert!(principal.is_authenticated());

        // an ordinary action the policy allows is still refused by the gate
        let err = apply_as(&engine, &principal, "model:ls", Vars::new())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");

        // a setuser naming someone else is refused too
        let err = apply_as(
            &engine,
            &principal,
            "acl:setuser",
            Vars::new().with("user", json!({ "name": "u2", "add_passwords": ["p"] })),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");

        // the password change naming itself passes the gate
        let ok = apply_as(
            &engine,
            &principal,
            "acl:setuser",
            Vars::new().with("user", json!({ "name": "u1", "add_passwords": ["new"] })),
        )
        .await
        .unwrap();
        assert_eq!(ok, json!(true));

        // the anonymous caller is not gated by an initial state at all: its
        // own policy still decides — no grant, so a login is the only way in
        let anonymous = engine.anonymous();
        assert!(matches!(
            apply_as(&engine, &anonymous, "model:ls", Vars::new())
                .await
                .unwrap_err(),
            Error::Unauthenticated(_)
        ));
        assert!(matches!(
            apply_as(&engine, &anonymous, "model:deploy", Vars::new())
                .await
                .unwrap_err(),
            Error::Unauthenticated(_)
        ));

        engine.close().await;
    }

    /// An engine with access control explicitly off. These cases exercise the
    /// dispatch table itself, so their caller must be unrestricted: the
    /// grant-free principal a normal engine resolves a tokenless caller to is
    /// covered by `the_anonymous_caller_holds_no_grant` above.
    async fn open_engine() -> crate::Engine {
        crate::Engine::builder()
            .disable_acl()
            .start()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn unknown_action_is_not_found() {
        let engine = open_engine().await;
        let err = apply(&engine, "no:such", Vars::new()).await.unwrap_err();
        assert!(matches!(err, Error::NotFound(_)));
        assert_eq!(err.to_string(), "not found: no:such");
    }

    /// `sys:status` answers the engine's own vitals: the version, a healthy
    /// word for every loop, the memory and cpu of this process, the store's
    /// self-reported footprint (the default engine runs the in-memory store)
    /// and the config it was built with. Process counts start at zero — the
    /// engine here has run nothing.
    #[tokio::test]
    async fn sys_status_answers_the_engine_vitals() {
        let engine = open_engine().await;
        let status = apply(&engine, "sys:status", Vars::new()).await.unwrap();

        assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(status["health"]["state"], "healthy");
        assert_eq!(status["health"]["loops"].as_array().map(Vec::len), Some(7));
        assert_eq!(status["health"]["store_writer"]["saturated"], false);
        assert!(status["health"]["store_writer"]["depth"].is_u64());
        assert!(
            status["memory"]["rss_bytes"].as_u64().unwrap_or_default() > 0,
            "a running process has a resident set: {status}"
        );
        assert_eq!(status["storage"]["kind"], "memory");
        assert!(
            status["storage"]["used_bytes"].is_u64(),
            "the in-memory store can always size itself: {status}"
        );
        assert_eq!(status["processes"]["total"], 0);
        assert_eq!(status["processes"]["active"], 0);
        assert!(
            status["cpu"]["logical_cores"].as_u64().unwrap_or_default() > 0,
            "a running process reports its cores: {status}"
        );
        // the config the engine parsed — empty for an engine built in code,
        // but present
        assert!(status["config"].is_object());
    }

    /// A tokenless caller is refused: `sys:status` is deliberately not in
    /// `@read` (its config section echoes the server's configuration), and
    /// the anonymous caller holds no grant at all — the refusal is the
    /// anonymous one, "needs a credential", not a deny of a named user.
    #[tokio::test]
    async fn sys_status_is_beyond_the_anonymous_caller() {
        let engine = crate::Engine::builder().start().await.unwrap();
        let reader = engine.anonymous();
        let err = apply_as(&engine, &reader, "sys:status", Vars::new())
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Unauthenticated(_)),
            "unexpected: {err:?}"
        );
        engine.close().await;
    }

    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn snap_add_ls_rm_roundtrip() {
        let engine = open_engine().await;
        let ret = apply(
            &engine,
            "snap:add",
            Vars::new()
                .with("provider", "tenant-a")
                .with("vars", vec!["profile".to_string(), "securets".to_string()])
                .with("timeout_ms", 1500u64)
                .with("on_missing", "error")
                .with("secret", "registration-secret"),
        )
        .await
        .unwrap();
        assert_eq!(ret, json!(true));

        let rows = apply(&engine, "snap:ls", Vars::new()).await.unwrap();
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["provider"], "tenant-a");
        assert_eq!(rows[0]["vars"], json!(["profile", "securets"]));
        assert_eq!(rows[0]["timeout_ms"], 1500);
        assert_eq!(rows[0]["on_missing"], "error");
        assert!(rows[0].get("secret").is_none(), "the hash never leaves");

        // the same secret updates the variable list; another is refused
        apply(
            &engine,
            "snap:add",
            Vars::new()
                .with("provider", "tenant-a")
                .with("vars", vec!["profile".to_string()])
                .with("secret", "registration-secret"),
        )
        .await
        .unwrap();
        let err = apply(
            &engine,
            "snap:add",
            Vars::new()
                .with("provider", "tenant-a")
                .with("vars", vec!["profile".to_string()])
                .with("secret", "other"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");

        let err = apply(
            &engine,
            "snap:rm",
            Vars::new()
                .with("provider", "tenant-a")
                .with("secret", "other"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");

        let ret = apply(
            &engine,
            "snap:rm",
            Vars::new()
                .with("provider", "tenant-a")
                .with("secret", "registration-secret"),
        )
        .await
        .unwrap();
        assert_eq!(ret, json!(true));
        let rows = apply(&engine, "snap:ls", Vars::new()).await.unwrap();
        assert_eq!(rows, json!([]));

        let err = apply(
            &engine,
            "snap:rm",
            Vars::new()
                .with("provider", "tenant-a")
                .with("secret", "registration-secret"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got: {err}");
        engine.close().await;
    }

    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn snap_add_validates_its_payload() {
        let engine = open_engine().await;
        for (payload, needle) in [
            (Vars::new(), "provider is required"),
            (
                Vars::new().with("provider", "t1").with("secret", "s"),
                "vars is required",
            ),
            (
                Vars::new()
                    .with("provider", "t1")
                    .with("vars", vec!["profile".to_string()]),
                "secret is required",
            ),
            (
                Vars::new()
                    .with("provider", "t/1")
                    .with("vars", vec!["profile".to_string()])
                    .with("secret", "s"),
                "invalid provider",
            ),
            (
                Vars::new()
                    .with("provider", "t1")
                    .with("vars", vec!["pro/file".to_string()])
                    .with("secret", "s"),
                "invalid variable",
            ),
        ] {
            let err = apply(&engine, "snap:add", payload).await.unwrap_err();
            assert!(matches!(err, Error::Invalid(_)), "{err:?}");
            assert!(err.to_string().contains(needle), "{err}");
        }
        engine.close().await;
    }

    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn snap_reply_wakes_the_request_and_rejects_another_provider() {
        let engine = open_engine().await;
        let req_id =
            engine
                .runtime()
                .fetch_registry()
                .preannounce("tenant-a", "profile", "{}", "requester");

        let mut provider = user("provider-a", &["snap:reply"]);
        provider.context = [("provider".to_string(), "tenant-a".to_string())]
            .into_iter()
            .collect();
        let provider = principal(&provider);

        let mut other = user("provider-b", &["snap:reply"]);
        other.context = [("provider".to_string(), "tenant-b".to_string())]
            .into_iter()
            .collect();
        let other = principal(&other);

        let ret = apply_as(
            &engine,
            &other,
            "snap:reply",
            Vars::new()
                .with("req_id", &req_id)
                .with("data", Vars::new().with("uid", "u1")),
        )
        .await
        .unwrap();
        assert_eq!(ret, json!(false));

        let ret = apply_as(
            &engine,
            &provider,
            "snap:reply",
            Vars::new()
                .with("req_id", &req_id)
                .with("data", Vars::new().with("uid", "u1")),
        )
        .await
        .unwrap();
        assert_eq!(ret, json!(true));

        // a late reply has nobody to wake
        let ret = apply_as(
            &engine,
            &provider,
            "snap:reply",
            Vars::new()
                .with("req_id", &req_id)
                .with("data", Vars::new().with("uid", "u1")),
        )
        .await
        .unwrap();
        assert_eq!(ret, json!(false));
        engine.close().await;
    }

    #[cfg(feature = "snap")]
    #[tokio::test]
    async fn snap_add_requires_the_deploy_grant() {
        let engine = acl_engine().await;
        let writer = principal(&user("w", &["@write"]));
        let err = apply_as(
            &engine,
            &writer,
            "snap:add",
            Vars::new()
                .with("provider", "t1")
                .with("vars", vec!["profile".to_string()])
                .with("secret", "s"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");

        let deployer = principal(&user("d", &["@deploy"]));
        apply_as(
            &engine,
            &deployer,
            "snap:add",
            Vars::new()
                .with("provider", "t1")
                .with("vars", vec!["profile".to_string()])
                .with("secret", "s"),
        )
        .await
        .unwrap();
        engine.close().await;
    }

    // ---- access control ----

    /// Compile one caller's policy into a principal. These tests are about
    /// enforcement, so the identity is built here and now: the registry that
    /// holds real users — and the login that produces their tokens — is the
    /// `acl` feature's, covered by `tests/acl_users.rs`.
    fn principal(policy: &crate::UserPolicy) -> crate::Principal {
        crate::Principal::from_policy(policy).unwrap()
    }

    /// One caller's policy: `allow` decides the commands, and `patterns` the
    /// resources the user may deploy and start. Every test model carries a
    /// single-segment `rn`, so `*` covers them all.
    fn user(name: &str, allow: &[&str]) -> crate::UserPolicy {
        crate::UserPolicy {
            name: name.to_string(),
            enabled: true,
            allow: allow.iter().map(|action| action.to_string()).collect(),
            patterns: vec!["*".to_string()],
            ..Default::default()
        }
    }

    /// The grants the tenant users share in the snapshot tests.
    const TENANT_ALLOW: &[&str] = &["model:deploy", "proc:start", "snap:ls", "snap:reply"];

    /// The engine the enforcement tests run on: no registry is installed — the
    /// default `AnonymousAcl` — so every caller is a principal compiled here.
    async fn acl_engine() -> crate::Engine {
        crate::Engine::builder().start().await.unwrap()
    }

    /// Without a credential the caller is the `anonymous` subject, which
    /// holds no grant: even the catalogue reads need a login, and the refusal
    /// says so rather than "denied".
    #[tokio::test]
    async fn the_anonymous_caller_holds_no_grant() {
        let engine = acl_engine().await;

        // `apply` is the anonymous in-process entry: nothing is served.
        for action in ["model:ls", "pack:ls", "model:deploy", "proc:ls"] {
            let err = apply(&engine, action, Vars::new()).await.unwrap_err();
            assert!(
                matches!(err, Error::Unauthenticated(_)),
                "'{action}' got: {err}"
            );
        }

        // every action but the ones that carry their own credential (and the
        // identity probe) needs a login
        let anonymous = engine.anonymous();
        for action in [
            "model:ls",
            "model:get",
            "pack:ls",
            "pack:get",
            "model:deploy",
            "proc:start",
            "snap:ls",
            "msg:sub",
            "acl:setuser",
        ] {
            assert!(
                matches!(
                    anonymous.check(action),
                    Err(crate::AclError::Unauthenticated(_))
                ),
                "'{action}' must need a credential"
            );
        }

        // a token that selects no session resolves to the same principal: no
        // registry is installed, so nothing authenticates at all
        let bogus = engine.acl().authenticate(Some("bogus")).unwrap();
        assert!(!bogus.is_authenticated());
        assert_eq!(bogus.subject(), crate::acl::ANONYMOUS_ROLE);
        assert!(bogus.check("model:ls").is_err());
    }

    #[tokio::test]
    async fn a_user_runs_only_the_actions_it_allows() {
        let engine = acl_engine().await;
        let principal = principal(&user("u1", TENANT_ALLOW));

        apply_as(&engine, &principal, "model:ls", Vars::new())
            .await
            .unwrap_err();

        // whoami is implicitly allowed, even though `model:ls` is not.
        let who = apply_as(&engine, &principal, crate::acl::ACTION_WHOAMI, Vars::new())
            .await
            .unwrap();
        assert_eq!(who["subject"], "u1");
        assert_eq!(who["unrestricted"], false);
    }

    /// The grants the two users share in the message tests: the delivery's
    /// owner and the channel's namespace decide the rest.
    #[cfg(feature = "delivery")]
    const MSG_ALLOW: &[&str] = &["model:deploy", "proc:start", "msg:ack", "msg:unsub"];

    /// Acking needs both the `msg:ack` grant and the delivery's channel
    /// subject: a peer with the same grant cannot settle another subject's
    /// delivery, while the channel's own subject can.
    #[cfg(feature = "delivery")]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_ack_is_scoped_to_the_channel_subject() {
        let engine = acl_engine().await;
        let u1 = principal(&user("u1", MSG_ALLOW));
        let u2 = principal(&user("u2", MSG_ALLOW));

        let workflow = crate::Workflow::from_yml(
            r#"
            id: ack_owner
            rn: ack_owner
            ver: 0.1.0
            steps:
                - id: step1
                  uses: acts.core.irq
            "#,
        )
        .unwrap();
        apply_as(
            &engine,
            &u1,
            "model:deploy",
            Vars::new().with("model", workflow.to_yml().unwrap()),
        )
        .await
        .unwrap();

        // u1's own channel receives the run's messages and stores their
        // deliveries — the row an ack names.
        let delivery = engine.signal(String::new());
        let d = delivery.clone();
        let chan = engine.channel_with_options(&ChannelOptions {
            id: ChannelOptions::subscription_id("u1", "client-1"),
            ack: true,
            ..Default::default()
        });
        chan.on_message(move |e| {
            let d = d.clone();
            async move {
                if let Some(id) = &e.delivery_id {
                    d.update(|data| data.clone_from(id));
                    d.close();
                }
            }
        });

        apply_as(
            &engine,
            &u1,
            "proc:start",
            Vars::new().with("id", "ack_owner"),
        )
        .await
        .unwrap();
        let delivery_id = delivery.recv().await;
        assert!(!delivery_id.is_empty());

        // u2 holds `msg:ack` too, but the delivery is addressed to u1's
        // channel namespace; possession plus the grant is not enough.
        let err = apply_as(
            &engine,
            &u2,
            "msg:ack",
            Vars::new().with("id", delivery_id.clone()),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");

        // The channel's own subject may ack it.
        apply_as(
            &engine,
            &u1,
            "msg:ack",
            Vars::new().with("id", delivery_id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(
            engine
                .runtime()
                .store()
                .deliveries()
                .find(&delivery_id)
                .await
                .unwrap()
                .unwrap()
                .status,
            crate::data::DeliveryStatus::Acked
        );
    }

    /// ...and a user without the grant cannot ack, however the delivery
    /// belongs.
    #[cfg(feature = "delivery")]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_ack_without_the_grant_is_refused() {
        let engine = acl_engine().await;
        let starter = principal(&user("starter", &["model:deploy", "proc:start", "msg:ls"]));

        // An ack channel is what stores a delivery row, and the row's id is
        // what the action names. The channel is engine-side, so it needs no
        // grant of its own.
        let delivery = engine.signal(String::new());
        let d = delivery.clone();
        let chan = engine.channel_with_options(&ChannelOptions {
            id: "ack-grant-client".to_string(),
            ack: true,
            ..Default::default()
        });
        chan.on_message(move |e| {
            let d = d.clone();
            async move {
                if let Some(id) = &e.delivery_id {
                    d.update(|data| data.clone_from(id));
                    d.close();
                }
            }
        });

        let workflow = crate::Workflow::from_yml(
            r#"
            id: ack_grant
            rn: ack_grant
            ver: 0.1.0
            steps:
                - id: step1
                  uses: acts.core.irq
            "#,
        )
        .unwrap();
        apply_as(
            &engine,
            &starter,
            "model:deploy",
            Vars::new().with("model", workflow.to_yml().unwrap()),
        )
        .await
        .unwrap();
        apply_as(
            &engine,
            &starter,
            "proc:start",
            Vars::new().with("id", "ack_grant"),
        )
        .await
        .unwrap();
        let delivery_id = delivery.recv().await;
        assert!(!delivery_id.is_empty());

        let err = apply_as(
            &engine,
            &starter,
            "msg:ack",
            Vars::new().with("id", delivery_id),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");
    }

    /// `msg:unsub` names a client id, not a channel: the subject is prefixed
    /// server-side, so the subscription a caller opened is the one its own
    /// unsub reaches — and no other subject's, whatever id it names.
    #[cfg(feature = "delivery")]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_unsub_reaches_only_the_callers_own_namespace() {
        let engine = acl_engine().await;
        let u1 = principal(&user("u1", MSG_ALLOW));
        let u2 = principal(&user("u2", MSG_ALLOW));

        let workflow = crate::Workflow::from_yml(
            r#"
            id: unsub_scope
            rn: unsub_scope
            ver: 0.1.0
            steps:
                - id: step1
                  uses: acts.core.irq
            "#,
        )
        .unwrap();
        apply_as(
            &engine,
            &u1,
            "model:deploy",
            Vars::new().with("model", workflow.to_yml().unwrap()),
        )
        .await
        .unwrap();

        // u1 subscribes under a client id u2 also names below. The channel
        // records the messages it received by id: an ack channel that never
        // acks has its delivery re-sent by the retry timer, and a redelivery
        // of a message already received is the same message reaching the
        // channel again, not a new one.
        let received = std::sync::Arc::new(parking_lot::Mutex::new(std::collections::HashSet::<
            String,
        >::new()));
        let seen = received.clone();
        let chan = engine.channel_with_options(&ChannelOptions {
            id: ChannelOptions::subscription_id("u1", "shared-client"),
            ack: true,
            ..Default::default()
        });
        chan.on_message(move |e| {
            let seen = seen.clone();
            async move {
                seen.lock().insert(e.id.clone());
            }
        });

        apply_as(
            &engine,
            &u2,
            "msg:unsub",
            Vars::new().with("client_id", "shared-client"),
        )
        .await
        .unwrap();

        // u2 names the same client id u1 subscribed under: u1's channel is
        // untouched and its stream still receives u1's run.
        apply_as(
            &engine,
            &u2,
            "msg:unsub",
            Vars::new().with("client_id", "shared-client"),
        )
        .await
        .unwrap();
        apply_as(
            &engine,
            &u1,
            "proc:start",
            Vars::new().with("id", "unsub_scope"),
        )
        .await
        .unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while received.lock().is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let after_foreign_unsub = received.lock().clone();
        assert!(
            !after_foreign_unsub.is_empty(),
            "another subject's unsub silenced u1's channel"
        );

        // The subscriber's own unsub names the same client id and DOES reach
        // its channel: the composition is symmetric, so the id a client
        // unsubscribes with is the id it subscribed with. The channel is
        // compared by the message ids it received, so the retry timer
        // re-sending the unacked delivery above (at-least-once) cannot read as
        // a second message arriving.
        apply_as(
            &engine,
            &u1,
            "msg:unsub",
            Vars::new().with("client_id", "shared-client"),
        )
        .await
        .unwrap();
        apply_as(
            &engine,
            &u1,
            "proc:start",
            Vars::new().with("id", "unsub_scope"),
        )
        .await
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(
            *received.lock(),
            after_foreign_unsub,
            "the subscriber's own unsub did not reach its channel"
        );
    }

    /// The persisted subscription channels are readable through the action
    /// table: a `msg:channels`/`msg:channel` grant lists and gets them (the
    /// channel key, subject, declared filters), and a caller without the
    /// grant is refused — a subscription's configuration is a read, like
    /// every catalogue row.
    #[cfg(feature = "delivery")]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn persisted_channels_are_readable_through_the_action_table() {
        let engine = acl_engine().await;
        let reader = principal(&user("reader", &["msg:channels", "msg:channel"]));
        let denied = principal(&user("denied", &["msg:ls"]));

        // a marked subscription registers and persists (the store write
        // rides its own task)
        engine
            .subscription_channel(
                "reader",
                &ChannelOptions {
                    id: ChannelOptions::subscription_id("reader", "cli-1"),
                    ack: true,
                    r#type: "step".to_string(),
                    rn: "orders:eu".to_string(),
                    ..Default::default()
                },
            )
            .on_message(|_| async {});
        let rows = engine
            .runtime()
            .store()
            .collection::<crate::store::data::Channel>();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if rows.find("reader/cli-1").await.unwrap().is_some() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the channel row never landed"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // the list carries the channel with its filters
        let listed = apply_as(&engine, &reader, "msg:channels", Vars::new())
            .await
            .unwrap();
        let row = listed["rows"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["id"] == serde_json::json!("reader/cli-1"))
            })
            .cloned()
            .unwrap_or_else(|| panic!("the registered channel must be listed: {listed}"));
        assert_eq!(row["subject"], serde_json::json!("reader"));
        assert_eq!(row["rn"], serde_json::json!("orders:eu"));
        assert_eq!(row["ack"], serde_json::json!(true));

        // one channel by key
        let one = apply_as(
            &engine,
            &reader,
            "msg:channel",
            Vars::new().with("id", "reader/cli-1"),
        )
        .await
        .unwrap();
        assert_eq!(one["type"], serde_json::json!("step"));
        assert_eq!(one["rn"], serde_json::json!("orders:eu"));

        // a caller without the grant is refused
        for (action, options) in [
            ("msg:channels", Vars::new()),
            ("msg:channel", Vars::new().with("id", "reader/cli-1")),
        ] {
            let err = apply_as(&engine, &denied, action, options)
                .await
                .unwrap_err();
            assert!(matches!(err, Error::Denied(_)), "{action}: got {err}");
        }
    }

    /// A run's directory is its own: `<root>/<pid>`, sealed into the process
    /// and reachable by a package through `Context::workdir`.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_run_is_confined_to_its_own_workdir() {
        let root = std::env::temp_dir().join(format!("acts_workdir_{}", crate::utils::longid()));
        // The directory root is the engine's now, not a user's: it comes from
        // `ConfigData.workdir` and every run is made under it.
        let mut config = crate::Config::default();
        config.data.workdir = Some(root.display().to_string());
        let engine = crate::Engine::builder()
            .set_config(&config)
            .start()
            .await
            .unwrap();
        assert_eq!(engine.config().workdir(), Some(root.clone()));
        let u1 = principal(&user("u1", &["model:deploy", "proc:start"]));

        // The root itself is not created up front: it may name a directory
        // that does not exist yet, and the first run materializes its own.
        assert!(!root.exists());

        let workflow = crate::Workflow::from_yml(
            r#"
            id: workdir_run
            rn: workdir_run
            ver: 0.1.0
            steps:
              - name: finish
                uses: acts.transform.set
                params:
                  dir: "${{ $env.WORK_DIR }}"
            "#,
        )
        .unwrap();

        // the run's completion, so its script's reading below is in hand
        let sig = engine.signal(());
        let done = sig.clone();
        engine.channel().on_complete(move |_| {
            let done = done.clone();
            async move { done.close() }
        });

        apply_as(
            &engine,
            &u1,
            "model:deploy",
            Vars::new().with("model", workflow.to_yml().unwrap()),
        )
        .await
        .unwrap();

        let pid = apply_as(
            &engine,
            &u1,
            "proc:start",
            Vars::new().with("id", "workdir_run").with("pid", "run1"),
        )
        .await
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();
        assert_eq!(pid, "run1");

        // The run got `<root>/<pid>`, and the workflow never saw the key.
        let dir = root.join("run1");
        assert!(dir.is_dir(), "workdir {} was not created", dir.display());
        let proc = engine.runtime().read_proc(&pid).await.unwrap().unwrap();
        assert_eq!(proc.workdir(), Some(dir.clone()));
        assert!(
            proc.tasks()
                .iter()
                .all(|task| task.data().get::<String>(consts::PROC_WORKDIR).is_none()),
            "the workflow must never see the private workdir key"
        );

        // ...and the run's own script finds the directory by name, the public
        // alias of the private key the workflow never saw
        sig.recv().await;
        // The run is finished: read it back through its projected rows (the
        // handle read before completion is a snapshot of the moment).
        let proc = engine.runtime().read_proc(&pid).await.unwrap().unwrap();
        assert_eq!(
            proc.tasks()
                .iter()
                .find(|task| task.data().get::<String>("dir").is_some())
                .unwrap()
                .data()
                .get::<String>("dir")
                .unwrap(),
            dir.display().to_string()
        );
        // The directory lives as long as the run's durable rows: once the run
        // finished and its deliveries settled, the sweeper that removes the
        // rows takes the workdir with them — a long-lived engine does not
        // accumulate one directory per historical process.
        for _ in 0..150 {
            if !dir.exists() {
                break;
            }
            let _ = engine.runtime().sweep_removable().await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            !dir.exists(),
            "the workdir {} must be removed with the process's rows",
            dir.display()
        );

        std::fs::remove_dir_all(&root).ok();
    }

    /// A pid is not a free-form string once it names a directory: a value that
    /// would place the run outside its root (or leave the filesystem's own
    /// segment vocabulary) is refused instead of confined.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_workdir_refuses_a_pid_that_is_not_one_directory() {
        let root = std::env::temp_dir().join(format!("acts_workdir_{}", crate::utils::longid()));
        let mut config = crate::Config::default();
        config.data.workdir = Some(root.display().to_string());
        let engine = crate::Engine::builder()
            .set_config(&config)
            .start()
            .await
            .unwrap();
        let u1 = principal(&user("u1", &["proc:start_from_model"]));
        let model = Vars::new()
            .with(
                "model",
                "id: w\nver: 0.1.0\nrn: probe\nsteps:\n  - name: s\n",
            )
            .with("fmt", "yml");

        for pid in ["..", ".", "a/b", "a\\b", "a:b"] {
            let err = apply_as(
                &engine,
                &u1,
                "proc:start_from_model",
                model.clone().with("pid", pid),
            )
            .await
            .expect_err(pid);
            assert!(
                err.to_string().contains("cannot be used as a workdir name"),
                "pid {pid:?} must be refused, got: {err}"
            );
        }

        // Nothing escaped: the root has no entries, not even `..`
        // materialized somewhere else.
        // A rejected pid may not create the root at all; either way it holds
        // no entries.
        let entries = std::fs::read_dir(&root).map(|dir| dir.count()).unwrap_or(0);
        assert_eq!(entries, 0, "nothing may be created under the workdir root");
        std::fs::remove_dir_all(&root).ok();
    }

    // ---- the wire table: every arm ----

    #[test]
    fn every_error_variant_displays_its_wire_kind() {
        assert_eq!(Error::NotFound("x".to_string()).to_string(), "not found: x");
        assert_eq!(Error::Invalid("bad".to_string()).to_string(), "bad");
        assert_eq!(Error::Internal("boom".to_string()).to_string(), "boom");
        assert_eq!(
            Error::Unauthenticated("token".to_string()).to_string(),
            "unauthenticated: token"
        );
        assert_eq!(
            Error::Denied("right".to_string()).to_string(),
            "permission denied: right"
        );
    }

    #[test]
    fn value_keeps_an_acl_refusal_apart_from_a_server_fault() {
        assert_eq!(value(Ok(1u8)).unwrap(), json!(1));
        assert_eq!(unit_ok(Ok(())).unwrap(), json!(true));
        assert!(matches!(
            value::<()>(Err(crate::ActError::Unauthenticated("u".to_string()))).unwrap_err(),
            Error::Unauthenticated(_)
        ));
        assert!(matches!(
            value::<()>(Err(crate::ActError::Denied("d".to_string()))).unwrap_err(),
            Error::Denied(_)
        ));
        assert!(matches!(
            value::<()>(Err(crate::ActError::Store("s".to_string()))).unwrap_err(),
            Error::Internal(_)
        ));
        assert!(matches!(
            value::<()>(Err(crate::ActError::NotFound("gone".to_string()))).unwrap_err(),
            Error::NotFound(_)
        ));
        assert!(matches!(
            value::<()>(Err(crate::ActError::Action("bad".to_string()))).unwrap_err(),
            Error::Invalid(_)
        ));
    }

    #[test]
    fn deny_and_acl_error_keep_the_refusal_kind() {
        assert!(matches!(
            deny(crate::AclError::Unauthenticated("u".to_string())),
            Error::Unauthenticated(_)
        ));
        assert!(matches!(
            deny(crate::AclError::Denied("d".to_string())),
            Error::Denied(_)
        ));

        for err in [
            crate::ActError::Config("c".to_string()),
            crate::ActError::Convert("v".to_string()),
            crate::ActError::Model("m".to_string()),
            crate::ActError::Action("a".to_string()),
        ] {
            assert!(
                matches!(acl_error(err), Error::Invalid(_)),
                "a caller's bad rule is invalid input"
            );
        }
        assert!(matches!(
            acl_error(crate::ActError::Unauthenticated("u".to_string())),
            Error::Unauthenticated(_)
        ));
        assert!(matches!(
            acl_error(crate::ActError::Denied("d".to_string())),
            Error::Denied(_)
        ));
        assert!(matches!(
            acl_error(crate::ActError::Store("s".to_string())),
            Error::Internal(_)
        ));
    }

    /// A registry whose management calls succeed, so the table's success
    /// arms (and the serializer behind them) run too.
    #[derive(Debug, Default)]
    struct TestAcl;

    fn tokens() -> crate::LoginTokens {
        crate::LoginTokens {
            token: "t".to_string(),
            refresh_token: "r".to_string(),
            expires_in: 60,
            refresh_expires_in: 60,
        }
    }

    #[async_trait::async_trait]
    impl crate::AccessControl for TestAcl {
        async fn load(&self, _store: std::sync::Arc<crate::Store>) -> crate::Result<()> {
            Ok(())
        }

        fn enabled(&self) -> bool {
            true
        }

        fn authenticate(
            &self,
            _token: Option<&str>,
        ) -> std::result::Result<crate::Principal, crate::AclError> {
            Ok(crate::Principal::unrestricted())
        }

        async fn login(
            &self,
            _user: &str,
            password: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            if password == "ok" {
                Ok(tokens())
            } else {
                Err(crate::AclError::Denied("bad password".to_string()))
            }
        }

        async fn refresh(
            &self,
            refresh_token: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            if refresh_token == "r" {
                Ok(tokens())
            } else {
                Err(crate::AclError::Unauthenticated(
                    "unknown refresh token".to_string(),
                ))
            }
        }

        async fn logout(&self, _token: &str) -> crate::Result<bool> {
            Ok(true)
        }

        async fn set_user(&self, _spec: &crate::UserSpec) -> crate::Result<()> {
            Ok(())
        }

        async fn del_user(&self, _name: &str) -> crate::Result<()> {
            Ok(())
        }

        async fn logout_user(&self, name: &str) -> crate::Result<bool> {
            Ok(name == "u1")
        }

        async fn set_user_enabled(&self, name: &str, _enabled: bool) -> crate::Result<bool> {
            Ok(name == "u1")
        }

        async fn user_names(&self) -> Vec<String> {
            vec!["u1".to_string()]
        }

        async fn get_user(&self, name: &str) -> Option<JsonValue> {
            (name == "u1").then(|| json!({ "name": "u1" }))
        }
    }

    /// With a working registry the management arms answer their success
    /// values (and a bad credential keeps its refusal kind).
    #[tokio::test]
    async fn the_acl_actions_answer_a_working_registry() {
        let engine = crate::Engine::builder()
            .set_acl(std::sync::Arc::new(TestAcl))
            .start()
            .await
            .unwrap();

        let login = apply(
            &engine,
            "acl:login",
            Vars::new().with("user", "u1").with("password", "ok"),
        )
        .await
        .unwrap();
        assert_eq!(login["token"], "t");
        let err = apply(
            &engine,
            "acl:login",
            Vars::new().with("user", "u1").with("password", "bad"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");

        let refreshed = apply(
            &engine,
            "acl:refresh",
            Vars::new().with("refresh_token", "r"),
        )
        .await
        .unwrap();
        assert_eq!(refreshed["refresh_token"], "r");
        let err = apply(
            &engine,
            "acl:refresh",
            Vars::new().with("refresh_token", "bad"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Unauthenticated(_)), "got: {err}");

        assert_eq!(
            apply(&engine, "acl:logout", Vars::new().with("token", "t"))
                .await
                .unwrap(),
            json!(true)
        );
        assert_eq!(
            apply(&engine, "acl:users", Vars::new()).await.unwrap(),
            json!(["u1"])
        );
        assert_eq!(
            apply(&engine, "acl:getuser", Vars::new().with("user", "u1"))
                .await
                .unwrap(),
            json!({"name": "u1"})
        );
        let err = apply(&engine, "acl:getuser", Vars::new().with("user", "u2"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got: {err}");

        assert_eq!(
            apply(
                &engine,
                "acl:setuser",
                Vars::new().with("user", json!({ "name": "u1", "enabled": true })),
            )
            .await
            .unwrap(),
            json!(true)
        );
        assert_eq!(
            apply(&engine, "acl:deluser", Vars::new().with("user", "u1"))
                .await
                .unwrap(),
            json!(true)
        );
        assert_eq!(
            apply(&engine, "acl:logout_user", Vars::new().with("user", "u1"))
                .await
                .unwrap(),
            json!(true)
        );
        let err = apply(
            &engine,
            "acl:logout_user",
            Vars::new().with("user", "ghost"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got: {err}");
        for action in ["acl:disable_user", "acl:enable_user"] {
            assert_eq!(
                apply(&engine, action, Vars::new().with("user", "u1"))
                    .await
                    .unwrap(),
                json!(true)
            );
            let err = apply(&engine, action, Vars::new().with("user", "ghost"))
                .await
                .unwrap_err();
            assert!(matches!(err, Error::NotFound(_)), "{action}: got {err}");
        }
    }

    /// One pass over the action table, so every arm's argument handling and
    /// error mapping runs. The catalogues are exercised against the engine's
    /// real store; things that do not exist answer their normal errors.
    #[tokio::test]
    async fn the_action_table_reaches_every_executor() {
        let engine = open_engine().await;

        // Task actions: a pid/tid pair that names nothing still runs the
        // arm's dispatch (the action itself then fails at the runtime).
        for action in [
            "act:push",
            "act:remove",
            "act:submit",
            "act:complete",
            "act:abort",
            "act:cancel",
            "act:back",
            "act:skip",
            "act:error",
            "act:transfer",
        ] {
            let _ = apply(
                &engine,
                action,
                Vars::new().with("pid", "nope").with("tid", "nope"),
            )
            .await;
        }

        // model catalogue
        let yml = "id: tbl\nver: 0.1.0\nrn: tbl\nsteps:\n  - name: s\n";
        let deployed = apply(
            &engine,
            "model:deploy",
            Vars::new()
                .with("model", yml)
                .with("mid", "tbl")
                .with("view", serde_json::json!({"a": 1})),
        )
        .await
        .unwrap();
        assert_eq!(deployed, json!(true));
        let err = apply(&engine, "model:deploy", Vars::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("model is required"));
        let err = apply(
            &engine,
            "model:deploy",
            Vars::new().with("model", "id: [unclosed"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got: {err}");
        // parses, but the model itself is invalid: the caller's input again
        let err = apply(
            &engine,
            "model:deploy",
            Vars::new().with(
                "model",
                "id: dup\nver: 0.1.0\nrn: dup\nsteps:\n  - id: same\n  - id: same\n",
            ),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got: {err}");
        for fmt in ["text", "tree", "yaml"] {
            let got = apply(
                &engine,
                "model:get",
                Vars::new().with("id", "tbl").with("fmt", fmt),
            )
            .await
            .unwrap();
            assert_eq!(got["id"], "tbl");
        }
        assert!(apply(&engine, "model:ls", Vars::new()).await.is_ok());
        assert!(
            apply(&engine, "model:get", Vars::new().with("id", "gone"))
                .await
                .is_err()
        );
        assert_eq!(
            apply(&engine, "model:rm", Vars::new().with("id", "tbl"))
                .await
                .unwrap(),
            json!(true)
        );

        // package catalogue
        assert!(apply(&engine, "pack:ls", Vars::new()).await.is_ok());
        let err = apply(&engine, "pack:publish", Vars::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("package 'id' is required"));
        let err = apply(
            &engine,
            "pack:publish",
            Vars::new().with("id", "p").with("run_as", "bogus"),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("'run_as' is invalid"));
        let err = apply(
            &engine,
            "pack:publish",
            Vars::new()
                .with("id", "p")
                .with("run_as", "func")
                .with("catalog", "bogus"),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("'catalog' is invalid"));
        let published = apply(
            &engine,
            "pack:publish",
            Vars::new()
                .with("id", "tbl-pack")
                .with("name", "pack")
                .with("desc", "d")
                .with("icon", "i")
                .with("doc", "doc")
                .with("version", "0.1.0")
                .with("schema", serde_json::json!({"type": "object"}))
                .with("options", serde_json::json!({"a": 1}))
                .with("run_as", "func")
                .with("catalog", "app")
                .with(
                    "resources",
                    vec![crate::ActResource {
                        name: "r".to_string(),
                        desc: "d".to_string(),
                        value: serde_json::json!(1),
                    }],
                ),
        )
        .await
        .unwrap();
        assert_eq!(published, json!(true));
        assert!(
            apply(&engine, "pack:get", Vars::new().with("id", "tbl-pack"))
                .await
                .is_ok()
        );
        assert!(
            apply(&engine, "pack:get", Vars::new().with("id", "gone"))
                .await
                .is_err()
        );
        assert_eq!(
            apply(&engine, "pack:rm", Vars::new().with("id", "tbl-pack"))
                .await
                .unwrap(),
            json!(true)
        );

        // process catalogue
        assert!(apply(&engine, "proc:ls", Vars::new()).await.is_ok());
        assert!(
            apply(&engine, "proc:get", Vars::new().with("pid", "gone"))
                .await
                .is_err()
        );
        assert!(
            apply(&engine, "proc:start", Vars::new().with("id", "gone-model"))
                .await
                .is_err()
        );
        let err = apply(&engine, "proc:start_from_model", Vars::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("fmt is required"));
        assert!(
            apply(
                &engine,
                "proc:start_from_model",
                Vars::new()
                    .with("fmt", "bogus")
                    .with("model", "id: m\nver: 0.1.0\nrn: m\nsteps:\n  - name: s\n"),
            )
            .await
            .is_err()
        );

        // task catalogue
        assert!(apply(&engine, "task:ls", Vars::new()).await.is_ok());
        let err = apply(
            &engine,
            "task:get",
            Vars::new().with("pid", "gone").with("tid", "gone"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got: {err}");
        let err = apply(&engine, "task:get", Vars::new().with("pid", "gone"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("tid is required"));

        // message catalogue and deliveries (`delivery` feature; without it
        // every `msg:` action but `msg:sub` answers the feature refusal)
        #[cfg(feature = "delivery")]
        {
            assert!(apply(&engine, "msg:ls", Vars::new()).await.is_ok());
            assert!(
                apply(&engine, "msg:get", Vars::new().with("id", "gone"))
                    .await
                    .is_err()
            );
            let _ = apply(&engine, "msg:ack", Vars::new().with("id", "gone")).await;
            assert_eq!(
                apply(&engine, "msg:redo_all", Vars::new()).await.unwrap(),
                JsonValue::Null
            );
            assert_eq!(
                apply(&engine, "msg:redo", Vars::new().with("id", "gone"))
                    .await
                    .unwrap(),
                JsonValue::Null
            );
            assert_eq!(
                apply(&engine, "msg:clear", Vars::new()).await.unwrap(),
                JsonValue::Null
            );
            assert_eq!(
                apply(&engine, "msg:clear", Vars::new().with("pid", "gone"))
                    .await
                    .unwrap(),
                JsonValue::Null
            );
            assert_eq!(
                apply(&engine, "msg:clear", Vars::new().with("id", "gone"))
                    .await
                    .unwrap(),
                JsonValue::Null
            );
            assert_eq!(
                apply(&engine, "msg:rm", Vars::new().with("id", "gone"))
                    .await
                    .unwrap(),
                json!(true),
                "deleting an absent delivery is an idempotent success"
            );
        }
        let sub = apply(
            &engine,
            crate::acl::ACTION_SUBSCRIBE,
            Vars::new().with("client_id", "c1"),
        )
        .await
        .unwrap();
        assert_eq!(sub, json!("system/c1"));
        #[cfg(feature = "delivery")]
        {
            let err = apply(&engine, "msg:unsub", Vars::new()).await.unwrap_err();
            assert!(err.to_string().contains("client_id is required"));
            assert_eq!(
                apply(&engine, "msg:unsub", Vars::new().with("client_id", "c1"))
                    .await
                    .unwrap(),
                JsonValue::Null
            );
        }

        // trigger catalogue
        assert!(apply(&engine, "evt:ls", Vars::new()).await.is_ok());
        assert!(
            apply(&engine, "evt:get", Vars::new().with("id", "gone"))
                .await
                .is_err()
        );
        let err = apply(&engine, "evt:start", Vars::new()).await.unwrap_err();
        assert!(err.to_string().contains("id is required"));
        assert!(
            apply(&engine, "evt:start", Vars::new().with("id", "gone"))
                .await
                .is_err()
        );

        // access-control management (the anonymous registry refuses writes
        // and answers no user, which is exactly what the table maps)
        let err = apply(&engine, "acl:setuser", Vars::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("user is required"));
        let err = apply(
            &engine,
            "acl:setuser",
            Vars::new().with("user", serde_json::json!({"name": "u1", "enabled": true})),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got: {err}");
        let err = apply(&engine, "acl:deluser", Vars::new().with("user", "u1"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "got: {err}");
        let err = apply(&engine, "acl:getuser", Vars::new().with("user", "u1"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got: {err}");
        assert_eq!(
            apply(&engine, "acl:users", Vars::new()).await.unwrap(),
            json!([])
        );

        // login/refresh/logout carry their own credential
        let err = apply(&engine, "acl:login", Vars::new()).await.unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");
        let err = apply(
            &engine,
            "acl:refresh",
            Vars::new().with("refresh_token", "r"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Denied(_)), "got: {err}");
        assert_eq!(
            apply(&engine, "acl:logout", Vars::new().with("token", "t"))
                .await
                .unwrap(),
            json!(false)
        );
    }

    /// `model:graph` answers a deployed model's declared nodes (workflow,
    /// branch, step) in declaration order with their kinds, without run state.
    #[tokio::test(flavor = "multi_thread")]
    async fn model_graph_answers_the_declared_nodes() {
        let engine = Engine::builder().start().await.unwrap();
        let principal = crate::Principal::unrestricted();
        let model = "id: declared-graph\nname: Declared Graph\nver: 0.1.0\nsteps:\n  - id: s1\n    name: first\n    branches:\n      - id: b1\n        if: 'true'\n        steps:\n          - id: nested\n            name: nested\n  - id: s2\n    name: second\n";
        apply_as(
            &engine,
            &principal,
            "model:deploy",
            Vars::new().with("model", model),
        )
        .await
        .unwrap();
        let graph = apply_as(
            &engine,
            &principal,
            "model:graph",
            Vars::new().with("id", "declared-graph"),
        )
        .await
        .unwrap();
        let graph: crate::ModelGraph = serde_json::from_value(graph).unwrap();
        assert_eq!(graph.id, "declared-graph");
        assert_eq!(graph.name, "Declared Graph");
        assert_eq!(
            graph
                .nodes
                .iter()
                .map(|node| (node.nid.as_str(), node.kind.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("$", "workflow"),
                ("s1", "step"),
                ("b1", "branch"),
                ("nested", "step"),
                ("s2", "step"),
            ]
        );
        assert_eq!(graph.nodes[2].parent.as_deref(), Some("s1"));
        assert!(graph.nodes.iter().all(|node| node.tid.is_none()));
        assert!(graph.nodes.iter().all(|node| node.state.is_none()));
        let err = apply_as(
            &engine,
            &principal,
            "model:graph",
            Vars::new().with("id", "gone"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::NotFound(_)), "got: {err}");
        engine.close().await;
    }

    /// `ping` answers the liveness probe without a grant, even for the
    /// anonymous caller: it reports pong, the engine version and the clock.
    #[tokio::test(flavor = "multi_thread")]
    async fn ping_answers_for_the_anonymous_caller() {
        let engine = Engine::builder().start().await.unwrap();
        let anonymous = engine.anonymous();
        let before = crate::utils::time::time_millis();
        let answer = apply_as(&engine, &anonymous, crate::acl::ACTION_PING, Vars::new())
            .await
            .unwrap();
        let after = crate::utils::time::time_millis();
        assert_eq!(answer["pong"], json!(true));
        assert_eq!(answer["version"], json!(crate::VERSION));
        let timestamp = answer["timestamp"].as_i64().expect("a timestamp");
        assert!(
            (before..=after).contains(&timestamp),
            "timestamp {timestamp} outside {before}..={after}"
        );
        engine.close().await;
    }

    /// `proc:graph` answers the run's declared model over the wire: the model
    /// id and every node in declaration order, including the nodes no
    /// execution has reached.
    #[tokio::test(flavor = "multi_thread")]
    async fn proc_graph_answers_the_runs_declared_model() {
        let engine = Engine::builder().start().await.unwrap();
        // Run data is not the catalogue: `proc:*` reads need a caller with
        // the grant, exactly like `proc:get`/`proc:ls`.
        let principal = crate::Principal::unrestricted();
        let model = "id: graph-model\nver: 0.1.0\nsteps:\n  - name: s1\n    id: s1\n  - name: s2\n    id: s2\n";
        let started = apply_as(
            &engine,
            &principal,
            "proc:start_from_model",
            Vars::new().with("fmt", "yaml").with("model", model),
        )
        .await
        .unwrap();
        let pid = started.as_str().expect("the start answers the pid");
        let graph = apply_as(
            &engine,
            &principal,
            "proc:graph",
            Vars::new().with("pid", pid),
        )
        .await
        .unwrap();
        let graph: crate::ProcessGraph = serde_json::from_value(graph).unwrap();
        assert_eq!(graph.pid, pid);
        assert_eq!(graph.mid, "graph-model");
        assert_eq!(
            graph
                .nodes
                .iter()
                .map(|node| node.nid.as_str())
                .collect::<Vec<_>>(),
            vec!["$", "s1", "s2"]
        );
        assert_eq!(graph.nodes[0].kind, "workflow");
        assert_eq!(graph.nodes[1].kind, "step");
        assert_eq!(graph.nodes[1].parent.as_deref(), Some("$"));
        // A missing pid is the same refusal `proc:get` answers.
        assert!(
            apply_as(
                &engine,
                &principal,
                "proc:graph",
                Vars::new().with("pid", "gone")
            )
            .await
            .is_err()
        );
        engine.close().await;
    }
}
