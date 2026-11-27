//! The customer's web server role: it owns the browser side of the acts run.
//!
//! - **inbound**: connects over the client channel crate (`acts-channel`:
//!   login + token refresh + a decoded subscription) and re-broadcasts the
//!   interesting messages (`type=step` act-parking, `type=ui` envelopes,
//!   workflow settle) to the browser over SSE;
//! - **outbound**: maps the `@a2ui/react` renderer's action events onto the
//!   engine's actions — `submit` (the first step's form) and `approve`/
//!   `reject` (the second step's decision) → `act:complete` with the action
//!   context as outputs, `refresh` → `ui:fetch`;
//! - **static**: serves the vite-built page from `web/dist` (`bun install
//!   && bun run build` in `web/` first); the page itself mounts the
//!   `@a2ui/react` renderer with a shadcn/ui-backed component catalog.
//!
//! The engine is a *different process* here (`a2ui-web-server` on
//! 127.0.0.1:10080): this server only speaks the client-channel protocol.
//!
//! Run: `cargo run -p acts-example-plugin-a2ui-web --bin a2ui-web` and open
//! http://127.0.0.1:9900 .

use acts_channel::{
    ActsChannel, ActsOptions, Subscription, Vars as ChanVars, model::Message as ChannelMessage,
};
use axum::{
    Json, Router,
    extract::{Query, State},
    response::Sse,
    routing::{get, post},
};
use serde_json::{Value as JsonValue, json};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tokio_stream::{StreamExt, wrappers::BroadcastStream};

/// The model this demo drives (deployed by `a2ui-web-server`).
const MODEL_ID: &str = "m-a2ui";
/// The account this server acts as (granted `@read` + `@execute` there).
const USER: &str = "alice";
const PASSWORD: &str = "alice-pass";
/// The engine's gRPC endpoint and this server's listen address.
const ENDPOINT: &str = "http://127.0.0.1:10080";
const LISTEN: &str = "127.0.0.1:9900";

struct App {
    /// the client channel: login, token refresh, subscription, actions
    chan: Arc<Mutex<ActsChannel>>,
    events: broadcast::Sender<String>,
    /// the run this server currently drives (single-run demo)
    run: Mutex<(Option<String>, Option<String>)>, // (pid, tid)
    /// the subscription's handle: its `wait` reports a dropped feed
    subscription: Mutex<Option<Subscription>>,
}

type Shared = Arc<App>;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let chan = ActsChannel::connect_with_password(ENDPOINT, USER, PASSWORD)
        .await
        .expect("connect and log in at the engine's gRPC endpoint");
    println!("logged in as {USER} at {ENDPOINT}");

    let (events, _) = broadcast::channel::<String>(512);
    let app = Arc::new(App {
        chan: Arc::new(Mutex::new(chan)),
        events,
        run: Mutex::new((None, None)),
        subscription: Mutex::new(None),
    });
    subscribe(app.clone());

    let router = Router::new()
        .route("/events", get(events_route))
        .route("/api/start", post(start))
        .route("/api/agent", post(agent))
        .fallback_service(static_dir())
        .with_state(app);

    let listener = tokio::net::TcpListener::bind(LISTEN).await?;
    println!("web ui on http://{LISTEN}");
    axum::serve(listener, router).await
}

/// The inbound side: one decoded subscription for the whole engine stream;
/// the SSE layer filters per browser by pid/tid.
fn subscribe(app: Shared) {
    tokio::spawn(async move {
        // clone the channel out of the lock: no guard may cross an await
        let mut chan = app.chan.lock().unwrap().clone();
        let handler_app = app.clone();
        let subscription = chan
            .subscribe(
                &format!("a2ui-web-{}", acts_channel::create_seq()),
                move |message: &ChannelMessage| broadcast_message(&handler_app, message),
                |error| eprintln!("subscription error: {error:?}"),
                &ActsOptions {
                    // the ui envelopes are a transient render stream: with
                    // `ack: true` the engine redelivers every unacked message
                    // and the browser sees each `createSurface` twice (the
                    // design's §7 replay risk); `ack=false` takes the
                    // broadcast as-is
                    ack: Some(false),
                    r#type: Some("*".to_string()),
                    ..Default::default()
                },
            )
            .await
            .expect("subscribe to the engine's messages");
        *app.subscription.lock().unwrap() = Some(subscription);
    });
}

fn broadcast_message(app: &App, message: &ChannelMessage) {
    println!(
        "broadcast_message: {}/{} {:?}",
        message.pid, message.tid, message
    );
    let event = match message.r#type.as_str() {
        // the act parked: its identity is what the browser needs first (in
        // this demo every parked step is an irq act)
        "step" if message.is_state("created") => {
            let mut run = app.run.lock().unwrap();
            run.0 = Some(message.pid.clone());
            run.1 = Some(message.tid.clone());
            json!({
                "kind": "act",
                "state": "created",
                "name": message.name,
                "pid": message.pid,
                "tid": message.tid,
            })
        }
        "ui" => {
            // the kernel wraps one envelope per message under `inputs.ui`
            // (`acts::ui::WIRE_ENVELOPE`), next to `inputs.options` (pid/tid)
            let envelope = message
                .inputs
                .get_value("ui")
                .cloned()
                .unwrap_or(JsonValue::Null);
            json!({
                "kind": "ui",
                "state": message.state,
                "pid": message.pid,
                "tid": message.tid,
                "envelope": envelope,
            })
        }
        "workflow"
            if message.is_state("completed")
                || message.is_state("error")
                || message.is_state("aborted")
                || message.is_state("cancelled") =>
        {
            // the engine's own vocabulary: the type stays `workflow`, the
            // state says whether the run settled
            json!({
                "kind": "workflow",
                "state": message.state,
                "outputs": message.outputs,
            })
        }
        _ => return,
    };
    let _ = app.events.send(event.to_string());
}

// ---------------------------------------------------------------- axum

/// The page is the vite build in `web/dist` (`bun install && bun run build`
/// there); everything that is not `/api/*` or `/events` serves from it.
fn static_dir() -> tower_http::services::ServeDir {
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("web")
        .join("dist");
    tower_http::services::ServeDir::new(dist)
}

#[derive(Clone, serde::Deserialize)]
struct EventQuery {
    pid: Option<String>,
    tid: Option<String>,
}

async fn events_route(
    State(app): State<Shared>,
    Query(query): Query<EventQuery>,
) -> Sse<
    impl tokio_stream::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>,
> {
    let rx = app.events.subscribe();
    // tokio-stream's filter_map is synchronous — the body needs no await
    let stream = BroadcastStream::new(rx).filter_map(move |event| {
        let query = query.clone();
        let text = event.ok()?;
        let value: JsonValue = serde_json::from_str(&text).ok()?;
        println!(
            "events_route: {text} for query pid={:?} tid={:?}",
            query.pid, query.tid
        );
        // keep only the run the browser asked for (empty filter = all)
        for (field, wanted) in [("pid", query.pid), ("tid", query.tid)] {
            if let Some(wanted) = wanted
                && value.get(field).and_then(JsonValue::as_str) != Some(wanted.as_str())
            {
                return None;
            }
        }
        Some(Ok::<_, std::convert::Infallible>(
            axum::response::sse::Event::default().data(text),
        ))
    });
    Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default())
}

/// The form lives in the declared UI of the `submit` step; starting a run
/// only seeds the applicant.
async fn start(State(app): State<Shared>) -> Json<JsonValue> {
    let vars = ChanVars::new().with("actor", USER);
    let mut chan = app.chan.lock().unwrap().clone();
    let reply = chan.start(MODEL_ID, vars).await;
    Json(match reply {
        Ok(result) => json!({ "ok": true, "pid": result.data }),
        Err(status) => json!({ "error": status.message() }),
    })
}

#[derive(serde::Deserialize)]
struct AgentBody {
    message: JsonValue,
    tid: Option<String>,
    pid: Option<String>,
}

/// The renderer's outbound side: one `action` wire message. The server maps
/// the action name onto the engine's actions — `submit` completes the first
/// act, `approve`/`reject` complete the second with `outputs.decision`, and
/// `refresh` re-fetches the UI.
async fn agent(State(app): State<Shared>, Json(body): Json<AgentBody>) -> Json<JsonValue> {
    let message = &body.message;
    // the explicit ui:fetch (the page sends it when the act parks)
    if message.get("name").and_then(JsonValue::as_str) == Some("ui:fetch") {
        return Json(fetch_ui(&app, body.pid.as_deref(), body.tid.as_deref()).await);
    }
    let Some(action) = message.get("action") else {
        return Json(json!({ "error": "the wire message carries no action" }));
    };
    let name = action.get("name").and_then(JsonValue::as_str).unwrap_or("");
    let context = action.get("context").cloned().unwrap_or_else(|| json!({}));

    let (pid, tid) = current_run(&app, body.pid, body.tid);
    let (Some(pid), Some(tid)) = (pid, tid) else {
        return Json(json!({ "error": "no run to act on: start one first" }));
    };

    match name {
        // the submit form and the decision buttons all complete their act;
        // the decision names additionally carry the key the model's route
        // reads (`decision`). The context's keys go out top-level: an
        // `act:complete` payload's keys land in the act's scope (and fold up
        // to the workflow root), which is what the next act's templates and
        // the route's branch guards read.
        "submit" | "approve" | "reject" => {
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
            Json(action_reply(&app, "act:complete", vars).await)
        }
        "refresh" => Json(fetch_ui(&app, Some(&pid), Some(&tid)).await),
        other => Json(json!({
            "error": format!("action '{other}' stays client-local; no engine mapping"),
        })),
    }
}

async fn action_reply(app: &App, name: &str, vars: ChanVars) -> JsonValue {
    // the decisions are fire-and-forget for the page: the engine announces
    // the outcome on the same stream the browser already listens to
    let mut chan = app.chan.lock().unwrap().clone();
    let reply = chan.send::<JsonValue>(name, vars).await;
    match reply {
        Ok(result) => json!({ "ok": true, "reply": result.data }),
        Err(status) => json!({ "error": status.message() }),
    }
}

async fn fetch_ui(app: &App, pid: Option<&str>, tid: Option<&str>) -> JsonValue {
    let (pid, tid) = current_run(app, pid.map(str::to_string), tid.map(str::to_string));
    let (Some(pid), Some(tid)) = (pid, tid) else {
        return json!({ "error": "no run to fetch a ui for" });
    };
    let vars = ChanVars::new()
        .with("pid", pid.as_str())
        .with("tid", tid.as_str());
    let mut chan = app.chan.lock().unwrap().clone();
    let reply = chan.send::<JsonValue>("ui:fetch", vars).await;
    match reply {
        Ok(result) => json!({ "ok": true, "reply": result.data }),
        Err(status) => json!({ "error": status.message() }),
    }
}

fn object(value: &JsonValue) -> serde_json::Map<String, JsonValue> {
    value.as_object().cloned().unwrap_or_default()
}

fn current_run(
    app: &App,
    pid: Option<String>,
    tid: Option<String>,
) -> (Option<String>, Option<String>) {
    let run = app.run.lock().unwrap();
    (pid.or_else(|| run.0.clone()), tid.or_else(|| run.1.clone()))
}
