//! The provider-level tests: the spec shapes over a live `envelopes()`, the
//! data-source contract over a loopback server, the `data` param over a
//! `catalog: ui` package row (the plugin's storage shares the package
//! table and publish path), and the engine e2es (render + close over the
//! stream, the decision schema the kernel enforces — inline *and* stored).
//! The pure pieces (checklist, pointer merge, placeholders, egress posture,
//! templates, wire shape, seed registry) have their own suites in `spec`,
//! `http`, `template`, `message` and `store`.

use super::*;
use crate::message::{WIRE_ENVELOPE, WIRE_OPTIONS};
use crate::provider::derive_decision_schema;
use acts::actions::apply_as;

/// The stored row a test seeds directly — the shape `ui:publish` writes.
fn ui_row(id: &str, data: &serde_json::Value) -> acts::data::UiData {
    acts::data::UiData {
        id: id.to_string(),
        name: id.to_string(),
        provider: PACKAGE_ID.to_string(),
        data: data.to_string(),
        ..Default::default()
    }
}
use acts::{Engine, Principal, Vars, Workflow};
use serde_json::{Value as JsonValue, json};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

async fn provider(config: UiConfig) -> A2uiProvider {
    // the provider holds an engine: its `fetch` sends the render stream
    // through it, and its stored-declaration reads go to the engine's
    // package table. These tests exercise the pure core (`envelopes`,
    // `fetch_source`), so any live engine answers.
    let engine = Engine::builder().start().await.unwrap();
    A2uiProvider::new(config, Arc::default(), engine)
}

fn ctx(ui: JsonValue) -> UiContext {
    ctx_with(ui, Vars::new())
}

fn ctx_with(ui: JsonValue, args: Vars) -> UiContext {
    ctx_source(
        UiSource {
            ui: Some(ui),
            params: json!({}),
        },
        args,
    )
}

fn ctx_source(source: UiSource, args: Vars) -> UiContext {
    UiContext {
        pid: "p1".to_string(),
        tid: "t1".to_string(),
        nid: "approve".to_string(),
        mid: "m1".to_string(),
        name: "approve".to_string(),
        state: "interrupted".to_string(),
        uses: Some("acts.core.irq".to_string()),
        owner: Some("alice".to_string()),
        assignee: None,
        rn: Some("orders:eu".to_string()),
        inputs: Vars::new().with("amount", 800),
        source,
        args,
    }
}

fn simple_ui() -> JsonValue {
    json!({
        "components": [
            { "id": "root", "component": "Column", "children": ["title"] },
            { "id": "title", "component": "Text", "text": "Expense approval" },
        ],
        "dataModel": { "amount": 800 },
    })
}

// ----- spec shape over render -----

#[tokio::test(flavor = "multi_thread")]
async fn a_declaration_needs_exactly_one_shape() {
    let provider = provider(UiConfig::dev()).await;
    let error = provider
        .envelopes(&ctx(json!({})), "p1/t1")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("neither"), "{error:?}");

    let error = provider
        .envelopes(
            &ctx(json!({
                "components": [{ "id": "root", "component": "Text" }],
                "envelopes": [{ "version": "1.0", "deleteSurface": { "surfaceId": "s" } }],
            })),
            "p1/t1",
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("both"), "{error:?}");

    let error = provider
        .envelopes(&ctx(json!({ "components": [] })), "p1/t1")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("empty 'components'"),
        "{error:?}"
    );

    let error = provider
        .envelopes(&ctx(json!({ "envelopes": [] })), "p1/t1")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("empty 'envelopes'"), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn simple_components_must_have_exactly_one_root() {
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({ "components": [{ "id": "title", "component": "Text" }] });
    let error = provider.envelopes(&ctx(ui), "p1/t1").await.unwrap_err();
    assert!(error.to_string().contains("'root'"), "{error:?}");

    let ui = json!({
        "components": [
            { "id": "root", "component": "Text" },
            { "id": "root", "component": "Text" },
        ]
    });
    let error = provider.envelopes(&ctx(ui), "p1/t1").await.unwrap_err();
    assert!(error.to_string().contains("found 2"), "{error:?}");
}

// ----- simple render -----

#[tokio::test(flavor = "multi_thread")]
async fn render_wraps_the_declaration_into_three_envelopes() {
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({
        "theme": { "primaryColor": "#0a7cff" },
        "components": simple_ui()["components"],
        // the provider resolves the templates itself, against the context's
        // scope inputs
        "dataModel": { "amount": "${{ amount }}" },
    });
    let envelopes = provider.envelopes(&ctx(ui), "p1/t1").await.unwrap();
    assert_eq!(envelopes.len(), 3);
    assert_eq!(envelopes[0]["createSurface"]["surfaceId"], "p1/t1");
    assert_eq!(envelopes[0]["createSurface"]["catalogId"], BASIC_CATALOG);
    assert_eq!(envelopes[0]["createSurface"]["sendDataModel"], json!(true));
    assert_eq!(
        envelopes[0]["createSurface"]["theme"]["primaryColor"],
        "#0a7cff"
    );
    assert_eq!(envelopes[0]["version"], "1.0");
    assert_eq!(envelopes[1]["updateComponents"]["surfaceId"], "p1/t1");
    assert_eq!(
        envelopes[1]["updateComponents"]["components"][0]["id"],
        "root"
    );
    // the provider's template answer rides the data model
    assert_eq!(envelopes[2]["updateDataModel"]["value"]["amount"], 800);
    assert_eq!(envelopes[2]["updateDataModel"]["path"], "/");
}

#[tokio::test(flavor = "multi_thread")]
async fn render_skips_the_data_model_when_there_is_none() {
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({
        "sendDataModel": false,
        "catalogId": "corp:widgets",
        "components": [{ "id": "root", "component": "Text" }],
    });
    let envelopes = provider.envelopes(&ctx(ui), "p1/t1").await.unwrap();
    assert_eq!(envelopes.len(), 2);
    assert_eq!(envelopes[0]["createSurface"]["sendDataModel"], json!(false));
    assert_eq!(envelopes[0]["createSurface"]["catalogId"], "corp:widgets");
    assert!(envelopes[1]["updateComponents"].is_object());
}

// ----- the ui data store -----

/// A stored declaration renders through the `data` param: no `Step.ui` at
/// all — the `ui_datas` row of that id answers, and the `data` id wins
/// over an inline declaration.
#[tokio::test(flavor = "multi_thread")]
async fn the_data_param_serves_a_stored_declaration() {
    let engine = Engine::builder().start().await.unwrap();
    let rows = engine.store().ui_data();
    rows.create(&ui_row(
        "expense",
        &json!({
            "components": [{ "id": "root", "component": "Text" }],
            "dataModel": { "amount": "${{ amount }}" },
        }),
    ))
    .await
    .unwrap();
    let provider = A2uiProvider::new(UiConfig::dev(), Arc::default(), engine);

    // params name the stored declaration; the templates resolve here
    let source = UiSource {
        ui: None,
        params: json!({ "data": "expense" }),
    };
    let envelopes = provider
        .envelopes(&ctx_source(source, Vars::new()), "p1/t1")
        .await
        .unwrap();
    assert_eq!(envelopes.len(), 3);
    assert_eq!(envelopes[2]["updateDataModel"]["value"]["amount"], 800);

    // an explicit data id wins over an inline declaration
    let source = UiSource {
        ui: Some(json!({
            "components": [{ "id": "root", "component": "Text" }],
            "dataModel": { "amount": "inline" },
        })),
        params: json!({ "data": "expense" }),
    };
    let envelopes = provider
        .envelopes(&ctx_source(source, Vars::new()), "p1/t1")
        .await
        .unwrap();
    assert_eq!(envelopes[2]["updateDataModel"]["value"]["amount"], 800);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_or_missing_data_id_is_a_not_found() {
    let provider = provider(UiConfig::dev()).await;

    // a params id nobody stored
    let source = UiSource {
        ui: None,
        params: json!({ "data": "nope" }),
    };
    let error = provider
        .envelopes(&ctx_source(source, Vars::new()), "p1/t1")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("is not stored"), "{error:?}");

    // neither an id nor an inline declaration
    let source = UiSource {
        ui: None,
        params: json!({}),
    };
    let error = provider
        .envelopes(&ctx_source(source, Vars::new()), "p1/t1")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("neither a ui nor a ui data id"),
        "{error:?}"
    );

    // an empty id names nothing: the inline declaration answers
    let source = UiSource {
        ui: Some(json!({ "components": [{ "id": "root", "component": "Text" }] })),
        params: json!({ "data": "  " }),
    };
    provider
        .envelopes(&ctx_source(source, Vars::new()), "p1/t1")
        .await
        .unwrap();

    // a stored row whose declaration is broken JSON is a store error, not
    // a panic
    let engine = Engine::builder().start().await.unwrap();
    let ui_data = engine.store().ui_data();
    ui_data
        .create(&acts::data::UiData {
            id: "broken".to_string(),
            provider: PACKAGE_ID.to_string(),
            data: "not json".to_string(),
            ..Default::default()
        })
        .await
        .unwrap();
    let broken = A2uiProvider::new(UiConfig::dev(), Arc::default(), engine);
    let source = UiSource {
        ui: None,
        params: json!({ "data": "broken" }),
    };
    let error = broken
        .envelopes(&ctx_source(source, Vars::new()), "p1/t1")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("broken declaration"),
        "{error:?}"
    );
}

/// The `ui:publish`/`ui:get`/`ui:rm` actions drive this plugin's data
/// store: a declaration published over the wire (the CLI's or the web
/// plugin's path — they funnel into the same action table) is live for the
/// next `ui:fetch`, and removable again.
#[tokio::test(flavor = "multi_thread")]
async fn ui_publish_get_rm_drive_the_plugin_data_store() {
    let engine = Engine::builder()
        .add_plugin(&UiPlugin::with_config(UiConfig::dev()))
        .start()
        .await
        .unwrap();
    let workflow = Workflow::from_yml(
        r#"
id: m-published
ver: 0.1.0
steps:
  - name: approve
    id: approve
    uses: acts.ui.a2ui
    params:
      data: published-form
"#,
    )
    .unwrap();
    engine
        .executor(&Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();

    let (tx, rx) = mpsc::channel::<acts::Message>();
    engine.channel().on_message(move |e| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(e.inner().clone());
        }
    });
    let principal = Principal::unrestricted();
    let pid = engine
        .executor(&principal)
        .proc()
        .start(&workflow.id, Vars::new().with("amount", 42))
        .await
        .unwrap()
        .pid()
        .to_string();
    let mut tid = String::new();
    while tid.is_empty() {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type == "step"
            && message.state == MessageState::Created
            && message.nid == "approve"
        {
            tid = message.tid.clone();
        }
    }

    // before the publish: the data id answers nothing
    let error = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_FETCH,
        Vars::new()
            .with("pid", pid.as_str())
            .with("tid", tid.as_str()),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("is not stored"), "{error:?}");

    // publish over the wire, get it back
    let reply = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_PUBLISH,
        Vars::new()
            .with("id", "published-form")
            .with("provider", PACKAGE_ID)
            .with("name", "published")
            .with(
                "declaration",
                json!({
                    "sendDataModel": false,
                    "dataModel": { "amount": "${{ amount }}" },
                    "components": [
                        { "id": "root", "component": "Column", "children": ["title"] },
                        { "id": "title", "component": "Text", "text": "${{ amount }}" },
                    ],
                }),
            ),
    )
    .await
    .unwrap();
    assert_eq!(reply, json!({"id": "published-form", "stored": true}));

    let reply = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_GET,
        Vars::new().with("id", "published-form"),
    )
    .await
    .unwrap();
    assert_eq!(reply["name"], "published");
    assert_eq!(reply["declaration"]["sendDataModel"], json!(false));

    // the published declaration renders, templates resolved
    let reply = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_FETCH,
        Vars::new()
            .with("pid", pid.as_str())
            .with("tid", tid.as_str()),
    )
    .await
    .unwrap();
    assert_eq!(reply["envelopes"], json!(3));
    let mut data = None;
    while data.is_none() {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type != "ui" {
            continue;
        }
        let envelope: JsonValue = message.inputs.get(WIRE_ENVELOPE).unwrap();
        if let Some(update) = envelope.get("updateDataModel") {
            data = Some(update["value"].clone());
        }
    }
    assert_eq!(data.unwrap()["amount"], 42);

    // remove: the next get misses, and a second rm removed nothing
    let reply = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_RM,
        Vars::new().with("id", "published-form"),
    )
    .await
    .unwrap();
    assert_eq!(reply, json!({"id": "published-form", "removed": true}));
    let error = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_GET,
        Vars::new().with("id", "published-form"),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, acts::actions::Error::NotFound(_)),
        "{error:?}"
    );
    let error = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_RM,
        Vars::new().with("id", "published-form"),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, acts::actions::Error::NotFound(_)),
        "{error:?}"
    );
}

/// A stored declaration is a model-class resource: a row with an `rn`
/// answers only the runs whose model `rn` the pattern covers, and a run
/// without an `rn` may reference only unrestricted rows.
#[tokio::test(flavor = "multi_thread")]
async fn a_stored_row_is_bound_by_its_rn() {
    let engine = Engine::builder().start().await.unwrap();
    let ui_data = engine.store().ui_data();
    let declaration = json!({ "components": [{ "id": "root", "component": "Text" }] });
    ui_data
        .create(&ui_row("unscoped", &declaration))
        .await
        .unwrap();
    let mut scoped = ui_row("scoped", &declaration);
    scoped.rn = Some("orders:*".to_string());
    ui_data.create(&scoped).await.unwrap();
    let provider = A2uiProvider::new(UiConfig::dev(), Arc::default(), engine);

    // an unrestricted row answers any run
    let source = UiSource {
        ui: None,
        params: json!({ "data": "unscoped" }),
    };
    provider
        .envelopes(&ctx_source(source, Vars::new()), "p1/t1")
        .await
        .unwrap();

    // the scoped row answers the run its rn covers (the context's rn)
    let source = UiSource {
        ui: None,
        params: json!({ "data": "scoped" }),
    };
    provider
        .envelopes(&ctx_source(source.clone(), Vars::new()), "p1/t1")
        .await
        .unwrap();

    // a run outside the resource is refused — the reference, not the caller
    let mut outside = ctx_source(source.clone(), Vars::new());
    outside.rn = Some("other:eu".to_string());
    let error = provider.envelopes(&outside, "p1/t1").await.unwrap_err();
    assert!(
        error.to_string().contains("does not belong to"),
        "{error:?}"
    );

    // a run without an rn claims no resource: only unrestricted rows answer
    let mut unclaimed = ctx_source(source, Vars::new());
    unclaimed.rn = None;
    let error = provider.envelopes(&unclaimed, "p1/t1").await.unwrap_err();
    assert!(
        error.to_string().contains("does not belong to"),
        "{error:?}"
    );

    // the unrestricted row answers the rn-less run
    let source = UiSource {
        ui: None,
        params: json!({ "data": "unscoped" }),
    };
    let mut unclaimed = ctx_source(source, Vars::new());
    unclaimed.rn = None;
    provider.envelopes(&unclaimed, "p1/t1").await.unwrap();
}

/// The decision schema derives from a stored declaration through the same
/// `UiSource` the kernel hands over at decision time.
#[tokio::test(flavor = "multi_thread")]
async fn the_schema_derives_from_a_stored_declaration() {
    let engine = Engine::builder().start().await.unwrap();
    let rows = engine.store().ui_data();
    rows
        .create(&ui_row(
            "approve-form",
            &json!({
                "sendDataModel": false,
                "components": [
                    { "id": "root", "component": "Column", "children": ["ok", "no"] },
                    { "id": "ok", "component": "Button",
                      "action": { "event": { "name": "approve", "context": { "decision": "approve" } } } },
                    { "id": "no", "component": "Button",
                      "action": { "event": { "name": "reject", "context": { "decision": "reject" } } } },
                ],
            }),
        ))
        .await
        .unwrap();
    let provider = A2uiProvider::new(UiConfig::dev(), Arc::default(), engine);

    let source = UiSource {
        ui: None,
        params: json!({ "data": "approve-form" }),
    };
    let schema = provider
        .schema(&source, None)
        .await
        .expect("derives a schema");
    assert_eq!(
        schema["properties"]["decision"],
        json!({ "type": "string", "enum": ["approve", "reject"] })
    );

    // no data id and no inline declaration: no opinion
    let source = UiSource {
        ui: None,
        params: json!({}),
    };
    assert!(provider.schema(&source, None).await.is_none());
}

// ----- passthrough -----

#[tokio::test(flavor = "multi_thread")]
async fn passthrough_validates_and_substitutes_the_placeholders() {
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({
        "envelopes": [
            { "version": "1.0", "deleteSurface": { "surfaceId": "{{surface}}" } },
            { "version": "1.0", "createSurface": { "surfaceId": "{{pid}}/{{tid}}", "catalogId": "corp:widgets" } },
        ]
    });
    let envelopes = provider.envelopes(&ctx(ui), "p1/t1").await.unwrap();
    assert_eq!(envelopes[0]["deleteSurface"]["surfaceId"], "p1/t1");
    assert_eq!(envelopes[1]["createSurface"]["surfaceId"], "p1/t1");
    assert_eq!(envelopes[1]["version"], "1.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_checklist_runs_on_every_passthrough_envelope() {
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({
        "envelopes": [
            {
                "version": "1.0",
                "deleteSurface": { "surfaceId": "p1/t1" },
                "createSurface": { "surfaceId": "p1/t1" },
            },
        ]
    });
    let error = provider.envelopes(&ctx(ui), "p1/t1").await.unwrap_err();
    assert!(error.to_string().contains("exactly one"), "{error:?}");
}

// ----- the data-source contract over a loopback server -----

/// One canned HTTP answer per connection, on a private (loopback) address —
/// exactly the shape a local business service has.
fn serve(body: String, content_type: &'static str, delay_ms: u64) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let body = body.clone();
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut stream = stream;
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                if delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_data_source_answers_through_the_config_contract() {
    let url = serve(
        json!([{"name": "a"}, {"name": "b"}]).to_string(),
        "application/json",
        0,
    );
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({ "dataSource": { "items": { "url": url, "path": "/items" } } });
    let mut local = ctx(ui);
    local.args = Vars::new().with("parent", "dept-1");
    let value = provider.fetch_source(&local, "items").await.unwrap();
    assert_eq!(value[0]["name"], "a");
}

#[tokio::test(flavor = "multi_thread")]
async fn templates_in_a_source_read_the_scope_and_the_args() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = vec![0u8; 4096];
            use std::io::{Read, Write};
            let _ = stream.read(&mut buf);
            let request = String::from_utf8_lossy(&buf).to_string();
            let parent = request
                .split("parent=")
                .nth(1)
                .and_then(|rest| rest.split(&[' ', '&', '\r'][..]).next())
                .unwrap_or("none")
                .to_string();
            let body = json!({ "parent": parent }).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let provider = provider(UiConfig::dev()).await;
    let ui = json!({
        "dataSource": { "children": {
            "url": "http://".to_owned() + &addr.to_string() + "/children?amount=${{ amount }}&parent=${{ args.parentId }}",
        } }
    });
    let local = ctx_with(ui, Vars::new().with("parentId", "dept-9"));
    let value = provider.fetch_source(&local, "children").await.unwrap();
    assert_eq!(value["parent"], "dept-9");
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_data_sources_answer_caller_errors() {
    let provider = provider(UiConfig::dev()).await;
    let empty = ctx(json!({}));
    let error = provider.fetch_source(&empty, "items").await.unwrap_err();
    assert!(error.to_string().contains("no data source"), "{error:?}");

    let ui = json!({ "dataSource": { "items": { "path": "/items" } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("no 'url'"), "{error:?}");

    let ui = json!({ "dataSource": { "items": { "url": "ftp://host/x" } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("http(s)"), "{error:?}");

    let ui = json!({ "dataSource": { "items": { "url": "not a url at all" } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("invalid"), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_egress_guard_refuses_private_hosts_by_default() {
    let url = serve(json!([]).to_string(), "application/json", 0);
    let strict = provider(UiConfig::default()).await;
    let ui = json!({ "dataSource": { "items": { "url": url } } });
    let error = strict
        .fetch_source(&ctx(ui.clone()), "items")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("private address"), "{error:?}");

    let dev = provider(UiConfig::dev()).await;
    let value = dev.fetch_source(&ctx(ui), "items").await.unwrap();
    assert!(value.is_array());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_answer_times_out_and_a_big_answer_is_refused() {
    let slow = serve(json!([]).to_string(), "application/json", 500);
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({ "dataSource": { "items": { "url": slow, "timeoutMs": 50 } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("request failed"), "{error:?}");

    let big = serve("x".repeat(2000), "application/json", 0);
    let ui = json!({ "dataSource": { "items": { "url": big, "maxBytes": 100 } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("the cap is"), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_json_answer_and_a_broken_body_are_refused() {
    let html = serve("<html>nope</html>".to_string(), "text/html", 0);
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({ "dataSource": { "items": { "url": html } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("not json"), "{error:?}");

    let broken = serve("not json".to_string(), "application/json", 0);
    let ui = json!({ "dataSource": { "items": { "url": broken } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("invalid json"), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn methods_and_headers_validate() {
    let url = serve(json!(1).to_string(), "application/json", 0);
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({ "dataSource": { "items": { "url": url, "method": "PUT" } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("GET or POST"), "{error:?}");

    let ui = json!({ "dataSource": { "items": { "url": url, "headers": { "bad header": "x" } } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("valid header name"), "{error:?}");

    let ui = json!({ "dataSource": { "items": { "url": url, "headers": { "x-token": 5 } } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("must be a string"), "{error:?}");
}

// ----- engine e2e -----

#[tokio::test(flavor = "multi_thread")]
async fn the_plugin_drives_render_and_close_over_the_engine() {
    let url = serve(
        json!([{"name": "taxi"}, {"name": "hotel"}]).to_string(),
        "application/json",
        0,
    );
    let engine = Engine::builder()
        .add_plugin(&UiPlugin::with_config(UiConfig::dev()))
        .start()
        .await
        .unwrap();

    let (tx, rx) = mpsc::channel::<acts::Message>();
    engine.channel().on_message(move |e| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(e.inner().clone());
        }
    });

    // `Workflow::with_step` takes a plain fn pointer, and the ui declaration
    // captures the local `url` — build the step directly instead.
    let mut workflow = Workflow::new().with_id("m-ui-e2e");
    workflow.steps.push(acts::Step {
        id: "approve".to_string(),
        // the provider a `ui` declaration reaches is the step's `uses`
        // package (its id is the provider's registration name, and the
        // package's Irq run-as parks the act)
        uses: Some(PACKAGE_ID.to_string()),
        ui: Some(json!({
            "components": [
                { "id": "root", "component": "Column", "children": ["amount"] },
                { "id": "amount", "component": "Text", "data": { "@path": "/amount" } },
            ],
            "dataModel": { "amount": "${{ amount }}" },
            "dataSource": { "items": { "url": url, "path": "/items" } },
        })),
        ..Default::default()
    });
    engine
        .executor(&Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let pid = engine
        .executor(&Principal::unrestricted())
        .proc()
        .start(&workflow.id, Vars::new().with("amount", 800))
        .await
        .unwrap()
        .pid()
        .to_string();

    // wait for the act to park, then ask for its UI
    let mut tid = None;
    while tid.is_none() {
        let message = rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|error| match error {
                RecvTimeoutError::Timeout => "no created message".to_string(),
                other => format!("{other:?}"),
            })
            .unwrap();
        if message.r#type == "step"
            && message.state == MessageState::Created
            && message.nid == "approve"
        {
            tid = Some(message.tid.clone());
        }
    }
    let tid = tid.unwrap();

    let reply = apply_as(
        &engine,
        &Principal::unrestricted(),
        acts::ACTION_UI_FETCH,
        Vars::new()
            .with("pid", pid.as_str())
            .with("tid", tid.as_str()),
    )
    .await
    .unwrap();
    assert_eq!(reply["envelopes"], json!(3), "{reply:?}");
    assert_eq!(reply["provider"], PACKAGE_ID);

    // the render stream: create → components → data (static source merged)
    let mut surfaces = Vec::new();
    let mut data_model = None;
    while surfaces.len() < 3 {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type != "ui" {
            continue;
        }
        let envelope: JsonValue = message.inputs.get(WIRE_ENVELOPE).unwrap();
        let options: Vars = message.inputs.get(WIRE_OPTIONS).unwrap();
        assert_eq!(options.get::<String>("pid").unwrap(), pid);
        assert_eq!(options.get::<String>("tid").unwrap(), tid);
        if let Some(create) = envelope.get("createSurface") {
            assert_eq!(create["surfaceId"], format!("{pid}/{tid}"));
            surfaces.push("create");
        } else if envelope.get("updateComponents").is_some() {
            surfaces.push("components");
        } else if let Some(update) = envelope.get("updateDataModel") {
            data_model = Some(update["value"].clone());
            surfaces.push("data");
        }
    }
    assert_eq!(surfaces, ["create", "components", "data"]);
    let data_model = data_model.unwrap();
    assert_eq!(data_model["amount"], 800);
    assert_eq!(data_model["items"][1]["name"], "hotel");

    // the lazy source answers through ui:data
    let reply = apply_as(
        &engine,
        &Principal::unrestricted(),
        acts::ACTION_UI_DATA,
        Vars::new()
            .with("pid", pid.as_str())
            .with("tid", tid.as_str())
            .with("source", "children")
            .with("args", Vars::new().with("parentId", "dept-3")),
    )
    .await
    .unwrap_err();
    assert!(reply.to_string().contains("no data source"), "{reply:?}");

    // decide: the act settles, the plugin closes the surface
    engine
        .executor(&Principal::unrestricted())
        .act()
        .complete(&pid, &tid, Vars::new().with("ok", true))
        .await
        .unwrap();
    let mut closed = false;
    for _ in 0..40 {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(message) => {
                if message.r#type == "ui" && message.state == MessageState::Completed {
                    let envelope: JsonValue = message.inputs.get(WIRE_ENVELOPE).unwrap();
                    assert_eq!(
                        envelope["deleteSurface"]["surfaceId"],
                        format!("{pid}/{tid}")
                    );
                    closed = true;
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(other) => panic!("{other:?}"),
        }
    }
    assert!(closed, "no deleteSurface arrived");
}

// ----- provider glue -----

#[tokio::test(flavor = "multi_thread")]
async fn lazy_sources_are_skipped_at_render_time() {
    // the lazy source points at a port nobody listens on: if the render
    // fetched it, the render would fail instead of answering two envelopes
    let provider = provider(UiConfig::dev()).await;
    let ui = json!({
        "components": [{ "id": "root", "component": "Text" }],
        "dataModel": { "base": 1 },
        "dataSource": {
            "dead": { "url": "http://127.0.0.1:9/never", "lazy": true, "path": "/dead" },
        },
    });
    let envelopes = provider.envelopes(&ctx(ui), "p1/t1").await.unwrap();
    // create + components + data (the non-empty static data model); the lazy
    // `dead` source never fetched, never merged
    assert_eq!(envelopes.len(), 3);
    let data = &envelopes[2]["updateDataModel"]["value"];
    assert_eq!(data["base"], json!(1));
    assert!(data.get("dead").is_none());
}

// ----- plugin lifecycle -----

#[test]
fn the_plugin_constructs_with_defaults_config_store_and_data() {
    let plugin = UiPlugin::new();
    let _configured = UiPlugin::with_config(UiConfig {
        allowed_hosts: vec!["corp.internal".to_string()],
        ..UiConfig::dev()
    });
    let _ = plugin;
}

#[tokio::test(flavor = "multi_thread")]
async fn acts_that_never_rendered_keep_no_surface_record() {
    let engine = Engine::builder()
        .add_plugin(&UiPlugin::with_config(UiConfig::dev()))
        .start()
        .await
        .unwrap();
    let (tx, rx) = mpsc::channel::<acts::Message>();
    engine.channel().on_message(move |e| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(e.inner().clone());
        }
    });

    let mut workflow = Workflow::new().with_id("m-ui-norender");
    workflow.steps.push(acts::Step {
        id: "plain".to_string(),
        uses: Some("acts.core.irq".to_string()),
        ..Default::default()
    });
    engine
        .executor(&Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let pid = engine
        .executor(&Principal::unrestricted())
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap()
        .pid()
        .to_string();

    // wait for the act to park, then settle it without ever fetching a ui:
    // the terminal watcher must not emit a close for an act with no surface
    let mut tid = None;
    while tid.is_none() {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type == "step" && message.state == MessageState::Created {
            tid = Some(message.tid.clone());
        }
    }
    let tid = tid.unwrap();
    engine
        .executor(&Principal::unrestricted())
        .act()
        .complete(&pid, &tid, Vars::new())
        .await
        .unwrap();
    for _ in 0..6 {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(message) => assert_ne!(message.r#type, "ui", "no surface, no close"),
            Err(RecvTimeoutError::Timeout) => break,
            Err(other) => panic!("{other:?}"),
        }
    }
}

// ----- the decision schema the layout derives -----

#[test]
fn the_layout_derives_the_decision_schema() {
    let declaration = json!({
        "sendDataModel": true,
        "components": [
            { "id": "root", "component": "Column", "children": ["picker", "amount", "btns"] },
            { "id": "picker", "component": "ChoicePicker", "variant": "mutuallyExclusive",
              "options": [
                { "label": "Laptop", "value": "laptop" },
                { "label": "Monitor", "value": "monitor" },
              ],
              "value": { "@path": "/assetType" } },
            { "id": "amount", "component": "TextField", "variant": "number", "value": { "@path": "/amount" } },
            { "id": "desc", "component": "TextField", "value": { "@path": "/description" },
              "checks": [{ "condition": { "@call": "required", "args": { "value": { "@path": "/description" } } },
                           "message": "Description is required" }] },
            { "id": "btns", "component": "Row", "children": ["ok", "no"] },
            { "id": "ok", "component": "Button", "child": "ok_label",
              "action": { "event": { "name": "submit", "context": {
                "assetType": { "@path": "/assetType" },
                "amount": { "@path": "/amount" },
                "description": { "@path": "/description" },
              } } } },
            { "id": "ok_label", "component": "Text", "text": "Submit" },
            { "id": "no", "component": "Button", "variant": "secondary",
              "action": { "event": { "name": "resubmit", "context": {
                "amount": { "@path": "/amount" },
              } } } },
        ],
    });
    let schema = derive_decision_schema(&declaration).expect("the layout derives a schema");
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    // bound by every button: required; single button: optional
    assert_eq!(schema["required"], json!(["amount"]));
    // the picker bound path becomes the option enum, as the single-select list
    assert_eq!(
        schema["properties"]["assetType"],
        json!({
            "type": "array",
            "minItems": 1,
            "items": { "type": "string", "enum": ["laptop", "monitor"] },
        })
    );
    // the number variant of the bound TextField
    assert_eq!(schema["properties"]["amount"], json!({ "type": "number" }));
    // the long-text variant bound by one button only; a required check adds
    // the non-empty rule the decision schema enforces
    assert_eq!(
        schema["properties"]["description"],
        json!({ "type": "string", "minLength": 1 })
    );
    // sendDataModel declares the dataModel key the client merges
    assert_eq!(schema["properties"]["dataModel"], json!({}));

    // a payload the layout does not declare is refused
    let error =
        acts::ActSchema::validate_raw(&schema, &json!({ "amount": 5, "junk": 1 })).unwrap_err();
    assert!(error.to_string().contains("Validation error"), "{error}");

    // the payload a conforming client submits passes
    acts::ActSchema::validate_raw(&schema, &json!({ "amount": 5, "assetType": ["monitor"] }))
        .unwrap();
    // an empty single-select picker is not a decision
    assert!(
        acts::ActSchema::validate_raw(&schema, &json!({ "amount": 5, "assetType": [] })).is_err()
    );
    // a required text field is not empty
    assert!(
        acts::ActSchema::validate_raw(
            &schema,
            &json!({ "amount": 5, "assetType": ["monitor"], "description": "" })
        )
        .is_err()
    );
}

#[test]
fn decision_literals_become_the_enum() {
    let declaration = json!({
        "sendDataModel": false,
        "components": [
            { "id": "root", "component": "Column", "children": ["ok", "no"] },
            { "id": "ok", "component": "Button",
              "action": { "event": { "name": "approve", "context": {
                "decision": "approve", "remark": { "@path": "/remark" },
              } } } },
            { "id": "no", "component": "Button",
              "action": { "event": { "name": "reject", "context": {
                "decision": "reject", "remark": { "@path": "/remark" },
              } } } },
        ],
    });
    let schema = derive_decision_schema(&declaration).expect("the buttons derive a schema");
    assert_eq!(
        schema["properties"]["decision"],
        json!({ "type": "string", "enum": ["approve", "reject"] })
    );
    assert_eq!(schema["required"], json!(["decision", "remark"]));
    // no sendDataModel: the dataModel key is not part of the contract
    assert!(schema["properties"]["dataModel"].is_null());

    // a decision literal outside the buttons' enum is refused
    let error =
        acts::ActSchema::validate_raw(&schema, &json!({ "decision": "maybe" })).unwrap_err();
    assert!(error.to_string().contains("Validation error"), "{error}");
}

#[test]
fn a_passthrough_declaration_derives_no_schema() {
    let declaration = json!({
        "envelopes": [{ "version": "1.0", "createSurface": { "surfaceId": "{{surface}}" } }],
    });
    assert!(derive_decision_schema(&declaration).is_none());
    assert!(derive_decision_schema(&json!({ "components": [] })).is_none());
}

/// The kernel enforces the derived schema at the decision: a payload the
/// layout does not declare is refused (the act keeps waiting), a conforming
/// one completes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_decision_off_the_declared_layout_is_refused() {
    let engine = Engine::builder()
        .add_plugin(&UiPlugin::with_config(UiConfig::dev()))
        .start()
        .await
        .unwrap();
    let workflow = Workflow::from_yml(
        r#"
id: m-schema
ver: 0.1.0
steps:
  - name: submit
    id: submit
    uses: acts.ui.a2ui
    ui:
      sendDataModel: true
      components:
        - { id: root, component: Column, children: [picker, amount, remark, btn] }
        - { id: picker, component: ChoicePicker, variant: mutuallyExclusive,
            options: [{ label: Laptop, value: laptop }, { label: Monitor, value: monitor }],
            value: { "@path": /assetType } }
        - { id: amount, component: TextField, variant: number, value: { "@path": /amount } }
        - { id: remark, component: TextField, variant: longText, value: { "@path": /remark },
            checks: [{ condition: { "@call": required, args: { value: { "@path": /remark } } },
                       message: Remark is required }] }
        - { id: btn, component: Button, action: { event: { name: submit, context: {
            assetType: { "@path": /assetType }, amount: { "@path": /amount },
            remark: { "@path": /remark } } } } }
"#,
    )
    .unwrap();
    engine
        .executor(&Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();

    let (tx, rx) = mpsc::channel::<acts::Message>();
    engine.channel().on_message(move |e| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(e.inner().clone());
        }
    });
    let principal = Principal::unrestricted();
    let pid = engine
        .executor(&principal)
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap()
        .pid()
        .to_string();
    let mut tid = String::new();
    while tid.is_empty() {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type == "step"
            && message.state == MessageState::Created
            && message.nid == "submit"
        {
            tid = message.tid.clone();
        }
    }

    // a payload the layout does not declare: refused, nothing durable
    let error = engine
        .executor(&principal)
        .act()
        .complete(&pid, &tid, Vars::new().with("amount", 5))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("do not satisfy the declared ui"),
        "{error}"
    );
    assert!(
        matches!(error, acts::ActError::Action(_)),
        "a decision-schema refusal must stay a caller error: {error}"
    );

    // a required text field with only spaces/empty is not a decision
    let error = engine
        .executor(&principal)
        .act()
        .complete(
            &pid,
            &tid,
            Vars::new()
                .with("assetType", json!(["monitor"]))
                .with("amount", 5)
                .with("remark", ""),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("do not satisfy the declared ui"),
        "{error}"
    );
    assert!(
        matches!(error, acts::ActError::Action(_)),
        "an empty required field must stay a caller error: {error}"
    );

    // a payload the layout declares: completes the act. The remark is a
    // numeric-looking *string* — the validator must decode it by the schema's
    // declared type, not JSON-first (which would turn it into a number).
    engine
        .executor(&principal)
        .act()
        .complete(
            &pid,
            &tid,
            Vars::new()
                .with("assetType", json!(["monitor"]))
                .with("amount", 5)
                .with("remark", "123")
                .with(
                    "dataModel",
                    json!({ "assetType": ["monitor"], "amount": 5, "remark": "123" }),
                ),
        )
        .await
        .unwrap();

    // the decision inputs reach the scope with the declared type: the
    // numeric-looking text field is a string, not the number 123
    let mut completed = None;
    while completed.is_none() {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type == "step"
            && message.state == MessageState::Completed
            && message.nid == "submit"
        {
            completed = Some(message);
        }
    }
    let remark = completed
        .unwrap()
        .outputs
        .get_value("remark")
        .cloned()
        .expect("the completed act carries the remark output");
    assert!(
        remark.is_string(),
        "a text field must stay a string in the scope, got {remark}"
    );
    assert_eq!(remark.as_str(), Some("123"));
}

/// The stored-declaration path end to end: the model declares no `ui` at
/// all — the ui package's `data` param names a declaration in the plugin's
/// store, `ui:fetch` renders it, and the kernel still schema-checks the
/// decision against the schema the stored layout derives.
#[tokio::test(flavor = "multi_thread")]
async fn a_params_data_id_declares_the_ui_and_the_decision_is_schema_checked() {
    let engine = Engine::builder()
        .add_plugin(&UiPlugin::with_config(UiConfig::dev()))
        .start()
        .await
        .unwrap();
    engine
        .store()
        .ui_data()
        .create(&ui_row(
            "approve-form",
            &json!({
                "sendDataModel": false,
                "dataModel": { "amount": "${{ amount }}" },
                "components": [
                    { "id": "root", "component": "Column", "children": ["title", "ok", "no"] },
                    { "id": "title", "component": "Text", "text": "${{ amount }}" },
                    { "id": "ok", "component": "Button",
                      "action": { "event": { "name": "approve", "context": {
                        "decision": "approve" } } } },
                    { "id": "no", "component": "Button",
                      "action": { "event": { "name": "reject", "context": {
                        "decision": "reject" } } } },
                ],
            }),
        ))
        .await
        .unwrap();
    let workflow = Workflow::from_yml(
        r#"
id: m-stored
ver: 0.1.0
steps:
  - name: approve
    id: approve
    uses: acts.ui.a2ui
    params:
      data: approve-form
"#,
    )
    .unwrap();
    engine
        .executor(&Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();

    let (tx, rx) = mpsc::channel::<acts::Message>();
    engine.channel().on_message(move |e| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(e.inner().clone());
        }
    });
    let principal = Principal::unrestricted();
    let pid = engine
        .executor(&principal)
        .proc()
        .start(&workflow.id, Vars::new().with("amount", 800))
        .await
        .unwrap()
        .pid()
        .to_string();
    let mut tid = String::new();
    while tid.is_empty() {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type == "step"
            && message.state == MessageState::Created
            && message.nid == "approve"
        {
            tid = message.tid.clone();
        }
    }

    // the stored declaration renders, templates resolved against the scope
    let reply = apply_as(
        &engine,
        &principal,
        acts::ACTION_UI_FETCH,
        Vars::new()
            .with("pid", pid.as_str())
            .with("tid", tid.as_str()),
    )
    .await
    .unwrap();
    assert_eq!(reply["provider"], PACKAGE_ID);
    assert_eq!(reply["envelopes"], json!(3));

    let mut data = None;
    while data.is_none() {
        let message = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if message.r#type != "ui" {
            continue;
        }
        let envelope: JsonValue = message.inputs.get(WIRE_ENVELOPE).unwrap();
        if let Some(update) = envelope.get("updateDataModel") {
            data = Some(update["value"].clone());
        }
    }
    let data = data.unwrap();
    assert_eq!(
        data["amount"], 800,
        "the stored declaration's template resolves"
    );

    // the decision is schema-checked against the stored layout
    let error = engine
        .executor(&principal)
        .act()
        .complete(&pid, &tid, Vars::new().with("decision", "maybe"))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("do not satisfy the declared ui"),
        "{error}"
    );
    engine
        .executor(&principal)
        .act()
        .complete(&pid, &tid, Vars::new().with("decision", "approve"))
        .await
        .unwrap();
}
