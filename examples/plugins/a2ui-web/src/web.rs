//! The customer's web server role: it owns the browser side of the acts run.
//!
//! - **login**: the page has its own users (`alice`, `bob`); this server
//!   authenticates them and opens one engine channel per browser login
//!   **as the single acts service account** (`a2ui`). The web user table is
//!   the application's identity layer; acts sees one principal.
//! - **inbound**: the session routes the interesting messages
//!   (`type=step` act-parking, `type=ui` envelopes, workflow settle) to its
//!   own browser tab over SSE (`/events?session=…`). A run is streamed only
//!   to the session that started it: the start seeds `a2ui_session` into the
//!   run scope, so a second tab (or another web user) does not see or drive
//!   it.
//! - **catalog**: `GET /api/models` lists the deployed models and marks the
//!   ones the **web user** may start (the customer server's per-user model
//!   allowlist). `POST /api/start` enforces the same list before it starts
//!   the model as the service account.
//! - **outbound**: `/api/agent` maps the `@a2ui/react` renderer's action
//!   events onto the engine's actions — every action completes the parked
//!   act with the action context as outputs (`approve`/`reject` add
//!   `decision`), `refresh` → `ui:fetch`; `submit` events drive
//!   `ui:fetch` when an act parks.
//! - **static**: serves the vite-built page from `web/dist` (`bun install
//!   && bun run build` in `web/` first); the page itself mounts the
//!   `@a2ui/react` renderer with a shadcn/ui-backed component catalog.
//!
//! The engine is a *different process* here (`a2ui-web-server` on
//! 127.0.0.1:10080): this server only speaks the client-channel protocol.
//!
//! Run: `cargo run -p acts-example-plugin-a2ui-web --bin a2ui-web` and open
//! http://127.0.0.1:9900 . Web users: `alice`/`alice-pass` (asset flow) and
//! `bob`/`bob-pass` (data-source wizard).

use acts_channel::{ActsChannel, ActsOptions, Vars as ChanVars, model::Message as ChannelMessage};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::Sse,
    routing::{get, post},
};
use serde_json::{Value as JsonValue, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tokio_stream::{StreamExt, wrappers::BroadcastStream};

/// The engine's gRPC endpoint and this server's listen address.
const ENDPOINT: &str = "http://127.0.0.1:10080";
const LISTEN: &str = "127.0.0.1:9900";
/// The one acts account every browser session's channel logs in as.
const ENGINE_USER: &str = "a2ui";
const ENGINE_PASSWORD: &str = "a2ui-pass";

/// One application user of this web server: the page's identity and the
/// models it may start. The acts principal is always [`ENGINE_USER`].
struct WebUser {
    name: &'static str,
    password: &'static str,
    models: &'static [&'static str],
}

const WEB_USERS: &[WebUser] = &[
    WebUser {
        name: "alice",
        password: "alice-pass",
        models: &["m-a2ui"],
    },
    WebUser {
        name: "bob",
        password: "bob-pass",
        models: &["m-a2ui-wizard"],
    },
];

/// One browser login: its own engine channel (the service account's
/// subject), its own subscription, and the runs it started.
struct Session {
    id: String,
    /// the application user (the page's identity)
    user: String,
    /// the deployed model ids this web user may start
    models: Vec<String>,
    /// the declared subscription client id (`msg:unsub` names it back)
    client_id: String,
    chan: Mutex<ActsChannel>,
    events: broadcast::Sender<String>,
    /// the pids this browser session started
    runs: Mutex<HashSet<String>>,
}

struct App {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}

type Shared = Arc<App>;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let app = Arc::new(App {
        sessions: Mutex::new(HashMap::new()),
    });

    let router = Router::new()
        .route("/events", get(events_route))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/models", get(models))
        .route("/api/start", post(start))
        .route("/api/agent", post(agent))
        // the wizard's `dataSource` feeds; the engine fetches these (never
        // the browser), so they answer application data, not a session
        .route("/api/data/profile", get(data_profile))
        .route("/api/data/limits", get(data_limits))
        .fallback_service(static_dir())
        .with_state(app);

    let listener = tokio::net::TcpListener::bind(LISTEN).await?;
    println!("web ui on http://{LISTEN}");
    axum::serve(listener, router).await
}

fn lookup(app: &App, id: &str) -> Option<Arc<Session>> {
    app.sessions.lock().unwrap().get(id).cloned()
}

/// Open one login's channel and subscription. The subscription is the
/// caller's read of the stream: the engine gates it by the logged-in
/// subject's grants. The returned handle is dropped after the handshake —
/// dropping it leaves the feed running; the session's channel keeps the
/// feed alive, and `msg:unsub` ends it on logout.
async fn subscribe(session: Arc<Session>) -> Result<(), tonic::Status> {
    // clone the channel out of the lock: no guard may cross an await
    let mut chan = session.chan.lock().unwrap().clone();
    let handler = session.clone();
    let user = session.user.clone();
    chan.subscribe(
        &session.client_id,
        move |message: &ChannelMessage| broadcast_message(&handler, message),
        move |error| eprintln!("subscription error for {user}: {error:?}"),
        &ActsOptions {
            // the gRPC transport always registers an ack-backed channel;
            // ack each workflow message so the retry timer does not
            // replay it. The transient `ui` envelopes are never stored.
            ack: Some(true),
            r#type: Some("*".to_string()),
            ..Default::default()
        },
    )
    .await?;
    Ok(())
}

/// Route one engine message to the session's browser tab. A session only
/// carries the runs it started: the start seeds the session id into the run
/// scope, and the parked act's own message names it back. Other runs of the
/// same user (another tab) are dropped here; runs of another user never
/// reach the subscription at all (the engine's resource gate).
fn broadcast_message(session: &Session, message: &ChannelMessage) {
    match message.r#type.as_str() {
        "step" if message.is_state("created") => {
            let started_here = message
                .inputs
                .get_value("a2ui_session")
                .and_then(JsonValue::as_str)
                == Some(session.id.as_str());
            {
                let mut runs = session.runs.lock().unwrap();
                if started_here {
                    runs.insert(message.pid.clone());
                } else if !runs.contains(&message.pid) {
                    // another tab's (or another web user's) run: its pid is
                    // not this session's
                    return;
                }
            }
            let event = json!({
                "kind": "act",
                "state": "created",
                "name": message.name,
                "pid": message.pid,
                "tid": message.tid,
            });
            let _ = session.events.send(event.to_string());
        }
        "ui" => {
            if !session.runs.lock().unwrap().contains(&message.pid) {
                return;
            }
            // the kernel wraps one envelope per message under `inputs.ui`
            // (`acts::ui::WIRE_ENVELOPE`), next to `inputs.options` (pid/tid)
            let envelope = message
                .inputs
                .get_value("ui")
                .cloned()
                .unwrap_or(JsonValue::Null);
            let event = json!({
                "kind": "ui",
                "state": message.state,
                "pid": message.pid,
                "tid": message.tid,
                "envelope": envelope,
            });
            let _ = session.events.send(event.to_string());
        }
        "workflow"
            if message.is_state("completed")
                || message.is_state("error")
                || message.is_state("aborted")
                || message.is_state("cancelled") =>
        {
            // the engine's own vocabulary: the type stays `workflow`, the
            // state says whether the run settled. Only the session that
            // started the run hears the settle notice. The pid stays in the
            // set: the act's terminal `ui` close can trail the settle event.
            if !session.runs.lock().unwrap().contains(&message.pid) {
                return;
            }
            let event = json!({
                "kind": "workflow",
                "state": message.state,
                "pid": message.pid,
                "tid": message.tid,
                "outputs": message.outputs,
            });
            let _ = session.events.send(event.to_string());
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- data sources

#[derive(serde::Deserialize)]
struct ProfileQuery {
    user: Option<String>,
}

/// A user-specific profile fragment the wizard's `dataSource.profile` reads.
/// The engine fetches this endpoint with the browser user's `applicant` var
/// in the URL; the acts principal is the one service account either way.
async fn data_profile(Query(query): Query<ProfileQuery>) -> Json<JsonValue> {
    let (name, email) = match query.user.as_deref() {
        Some("alice") => ("Alice Chen", "alice@example.com"),
        Some("bob") => ("Bob Li", "bob@example.com"),
        _ => ("Guest", "guest@example.com"),
    };
    Json(json!({ "name": name, "email": email }))
}

/// A fixed policy fragment merged into the same surface data model.
async fn data_limits() -> Json<JsonValue> {
    Json(json!({
        "hint": "Auto-approval limit: $5,000 — valid budget codes: OPS, ENG",
    }))
}

// ---------------------------------------------------------------- static

/// The page is the vite build in `web/dist` (`bun install && bun run build`
/// there); everything that is not `/api/*` or `/events` serves from it.
fn static_dir() -> tower_http::services::ServeDir {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("web")
        .join("dist");
    tower_http::services::ServeDir::new(dist)
}

#[derive(serde::Deserialize)]
struct LoginBody {
    user: String,
    password: String,
}

/// The login page's endpoint. The **web user** is authenticated against the
/// application's own table; the engine channel then opens as the single acts
/// service account. The web user's model allowlist is the application's
/// authorization layer.
async fn login(State(app): State<Shared>, Json(body): Json<LoginBody>) -> Json<JsonValue> {
    let user = body.user.trim();
    let Some(web_user) = WEB_USERS
        .iter()
        .find(|candidate| candidate.name == user && candidate.password == body.password)
    else {
        return Json(json!({ "error": "invalid user or password" }));
    };
    let chan =
        match ActsChannel::connect_with_password(ENDPOINT, ENGINE_USER, ENGINE_PASSWORD).await {
            Ok(chan) => chan,
            Err(error) => {
                return Json(json!({
                    "error": format!("engine login failed: {error}"),
                }));
            }
        };
    let session = Arc::new(Session {
        id: acts_channel::create_seq(),
        user: web_user.name.to_string(),
        models: web_user.models.iter().map(|id| (*id).to_string()).collect(),
        client_id: format!("a2ui-web-{}", acts_channel::create_seq()),
        chan: Mutex::new(chan),
        events: broadcast::channel(512).0,
        runs: Mutex::new(HashSet::new()),
    });
    if let Err(status) = subscribe(session.clone()).await {
        return Json(json!({ "error": format!("subscription failed: {}", status.message()) }));
    }
    let id = session.id.clone();
    let user = session.user.clone();
    app.sessions.lock().unwrap().insert(id.clone(), session);
    Json(json!({ "ok": true, "session": id, "user": user }))
}

#[derive(serde::Deserialize)]
struct SessionBody {
    session: String,
}

/// End the browser session: end its engine subscription (the channel stays
/// registered until `msg:unsub`, so the row does not outlive the login) and
/// revoke its token. The feed task ends with the channel.
async fn logout(State(app): State<Shared>, Json(body): Json<SessionBody>) -> Json<JsonValue> {
    let Some(session) = app.sessions.lock().unwrap().remove(&body.session) else {
        return Json(json!({ "ok": true }));
    };
    let mut chan = session.chan.lock().unwrap().clone();
    let _ = chan
        .send::<JsonValue>(
            "msg:unsub",
            ChanVars::new().with("client_id", session.client_id.as_str()),
        )
        .await;
    let _ = chan.logout().await;
    Json(json!({ "ok": true }))
}

#[derive(serde::Deserialize)]
struct ModelsQuery {
    session: String,
}

/// The page's model catalog: every deployed model, with this **web user's**
/// startability (`allowed`) and the model's `rn` for display. The per-user
/// allowlist is the application's authorization layer; acts always sees the
/// one service account.
async fn models(State(app): State<Shared>, Query(query): Query<ModelsQuery>) -> Json<JsonValue> {
    let Some(session) = lookup(&app, &query.session) else {
        return Json(json!({ "error": "not logged in" }));
    };
    let mut chan = session.chan.lock().unwrap().clone();
    let list = match chan.send::<JsonValue>("model:ls", ChanVars::new()).await {
        Ok(list) => list,
        Err(status) => return Json(json!({ "error": status.message() })),
    };
    let rows = list
        .data
        .as_ref()
        .and_then(|data| data.get("rows"))
        .and_then(JsonValue::as_array)
        .cloned()
        .unwrap_or_default();
    let mut models = Vec::with_capacity(rows.len());
    for row in &rows {
        let id = row
            .get("id")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .to_string();
        // the list row carries the deployed model as YAML; lift its `rn` for
        // display (the start allowlist is the web layer's, checked on start)
        let rn = row
            .get("data")
            .and_then(JsonValue::as_str)
            .and_then(|text| serde_yaml::from_str::<JsonValue>(text).ok())
            .and_then(|model| {
                model
                    .get("rn")
                    .and_then(JsonValue::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        models.push(json!({
            "id": id,
            "name": row.get("name").cloned().unwrap_or(JsonValue::Null),
            "desc": row.get("desc").cloned().unwrap_or(JsonValue::Null),
            "rn": rn,
            "allowed": session.models.contains(&id),
        }));
    }
    Json(json!({
        "ok": true,
        "user": session.user,
        "models": models,
    }))
}

#[derive(serde::Deserialize)]
struct StartBody {
    session: String,
    model: String,
}

/// Start one deployed model as the acts service account, after the web
/// layer's per-user allowlist admits it. The run remembers the browser user
/// as `applicant` (template data) and the session as `a2ui_session` (stream
/// ownership).
async fn start(State(app): State<Shared>, Json(body): Json<StartBody>) -> Json<JsonValue> {
    let Some(session) = lookup(&app, &body.session) else {
        return Json(json!({ "error": "not logged in" }));
    };
    if !session.models.contains(&body.model) {
        return Json(json!({
            "error": format!(
                "web user '{}' may not start model '{}'",
                session.user, body.model
            ),
        }));
    }
    let vars = ChanVars::new()
        // the browser user the declaration can template (`applicant`)
        .with("applicant", session.user.as_str())
        // the parked act's message carries this back, so this session (not
        // another tab or web user) is the run's owner on the page
        .with("a2ui_session", session.id.as_str());
    let mut chan = session.chan.lock().unwrap().clone();
    let reply = chan.start(&body.model, vars).await;
    Json(match reply {
        Ok(result) => {
            if let Some(pid) = &result.data {
                session.runs.lock().unwrap().insert(pid.clone());
            }
            json!({ "ok": true, "pid": result.data })
        }
        Err(status) => json!({ "error": status.message() }),
    })
}

#[derive(serde::Deserialize)]
struct AgentBody {
    session: String,
    message: JsonValue,
    pid: Option<String>,
    tid: Option<String>,
}

/// The `(pid, tid)` a request may act on: the body's values, else the
/// action's `surfaceId` (`"{pid}/{tid}"`). The pid must be a run this
/// session started — another tab's run is refused.
fn action_run(
    session: &Session,
    action: Option<&JsonValue>,
    pid: Option<String>,
    tid: Option<String>,
) -> std::result::Result<(String, String), String> {
    let (pid, tid) = match (pid, tid) {
        (Some(pid), Some(tid)) => (pid, tid),
        _ => {
            let surface = action
                .and_then(|action| action.get("surfaceId"))
                .and_then(JsonValue::as_str)
                .ok_or_else(|| "the action names no surface; send pid and tid".to_string())?;
            let (pid, tid) = surface
                .split_once('/')
                .ok_or_else(|| "the surface id is not `pid/tid`".to_string())?;
            (pid.to_string(), tid.to_string())
        }
    };
    if !session.runs.lock().unwrap().contains(&pid) {
        return Err("the request names a run this session did not start".to_string());
    }
    Ok((pid, tid))
}

/// The renderer's outbound side: one `action` wire message (or the page's
/// explicit `ui:fetch`). Every action completes the parked act with the
/// action context as outputs — `approve`/`reject` additionally carry
/// `decision` — and `refresh` re-fetches the UI.
async fn agent(State(app): State<Shared>, Json(body): Json<AgentBody>) -> Json<JsonValue> {
    let Some(session) = lookup(&app, &body.session) else {
        return Json(json!({ "error": "not logged in" }));
    };
    let message = &body.message;
    let action = message.get("action");

    // the explicit ui:fetch (the page sends it when the act parks)
    if message.get("name").and_then(JsonValue::as_str) == Some("ui:fetch") {
        let (pid, tid) = match action_run(&session, action, body.pid.clone(), body.tid.clone()) {
            Ok(run) => run,
            Err(error) => return Json(json!({ "error": error })),
        };
        return Json(fetch_ui(&session, &pid, &tid).await);
    }

    let Some(action) = action else {
        return Json(json!({ "error": "the wire message carries no action" }));
    };
    let name = action.get("name").and_then(JsonValue::as_str).unwrap_or("");
    let context = action.get("context").cloned().unwrap_or_else(|| json!({}));
    let (pid, tid) = match action_run(&session, Some(action), body.pid.clone(), body.tid.clone()) {
        Ok(run) => run,
        Err(error) => return Json(json!({ "error": error })),
    };

    if name == "refresh" {
        return Json(fetch_ui(&session, &pid, &tid).await);
    }

    // every other action is the act's decision: the context's keys go out
    // top-level, so an `act:complete` payload lands in the act's scope (and
    // folds up to the workflow root), which is what the next act's templates
    // and the route's branch guards read.
    let mut outputs = object(&context);
    if matches!(name, "approve" | "reject") {
        outputs.insert("decision".to_string(), json!(name));
    }
    let mut vars = ChanVars::new()
        .with("pid", pid.as_str())
        .with("tid", tid.as_str());
    for (key, value) in outputs {
        vars = vars.with(&key, value);
    }
    Json(action_reply(&session, "act:complete", vars).await)
}

async fn action_reply(session: &Session, name: &str, vars: ChanVars) -> JsonValue {
    // the decisions are fire-and-forget for the page: the engine announces
    // the outcome on the same stream the browser already listens to
    let mut chan = session.chan.lock().unwrap().clone();
    let reply = chan.send::<JsonValue>(name, vars).await;
    match reply {
        Ok(result) => json!({ "ok": true, "reply": result.data }),
        Err(status) => json!({ "error": status.message() }),
    }
}

async fn fetch_ui(session: &Session, pid: &str, tid: &str) -> JsonValue {
    let vars = ChanVars::new().with("pid", pid).with("tid", tid);
    let mut chan = session.chan.lock().unwrap().clone();
    let reply = chan.send::<JsonValue>("ui:fetch", vars).await;
    match reply {
        Ok(result) => json!({ "ok": true, "reply": result.data }),
        Err(status) => json!({ "error": status.message() }),
    }
}

fn object(value: &JsonValue) -> serde_json::Map<String, JsonValue> {
    value.as_object().cloned().unwrap_or_default()
}

#[derive(serde::Deserialize)]
struct EventQuery {
    session: String,
}

/// One session's event stream: the runs it started, in order. The engine
/// already scoped the subscription to the logged-in user; the session scopes
/// it to its own runs.
async fn events_route(
    State(app): State<Shared>,
    Query(query): Query<EventQuery>,
) -> Result<
    Sse<
        impl tokio_stream::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>,
    >,
    StatusCode,
> {
    let session = lookup(&app, &query.session).ok_or(StatusCode::UNAUTHORIZED)?;
    let rx = session.events.subscribe();
    // tokio-stream's filter_map is synchronous — the body needs no await
    let stream = BroadcastStream::new(rx).filter_map(|event| {
        let text = event.ok()?;
        Some(Ok::<_, std::convert::Infallible>(
            axum::response::sse::Event::default().data(text),
        ))
    });
    Ok(Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default()))
}
