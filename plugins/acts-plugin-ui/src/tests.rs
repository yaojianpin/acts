//! The provider-level tests: the spec shapes over a live `render`, the
//! data-source contract over a loopback server, and one engine e2e. The
//! pure pieces (checklist, pointer merge, placeholders, egress posture)
//! have their own suites in `spec` and `http`.

use super::*;
use crate::provider::derive_decision_schema;
use acts::actions::apply_as;
use acts::{Principal, Vars, Workflow};
use serde_json::{Value as JsonValue, json};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

fn provider(config: UiConfig) -> A2uiProvider {
    A2uiProvider::new(config, Arc::default())
}

fn ctx(ui: JsonValue) -> UiContext {
    ctx_with(ui, Vars::new())
}

fn ctx_with(ui: JsonValue, args: Vars) -> UiContext {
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
        ui,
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

#[tokio::test]
async fn a_declaration_needs_exactly_one_shape() {
    let provider = provider(UiConfig::dev());
    let error = provider.render(&ctx(json!({}))).await.unwrap_err();
    assert!(error.to_string().contains("neither"), "{error:?}");

    let error = provider
        .render(&ctx(json!({
            "components": [{ "id": "root", "component": "Text" }],
            "envelopes": [{ "version": "1.0", "deleteSurface": { "surfaceId": "s" } }],
        })))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("both"), "{error:?}");

    let error = provider
        .render(&ctx(json!({ "components": [] })))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("empty 'components'"),
        "{error:?}"
    );

    let error = provider
        .render(&ctx(json!({ "envelopes": [] })))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("empty 'envelopes'"), "{error:?}");
}

#[tokio::test]
async fn simple_components_must_have_exactly_one_root() {
    let provider = provider(UiConfig::dev());
    let ui = json!({ "components": [{ "id": "title", "component": "Text" }] });
    let error = provider.render(&ctx(ui)).await.unwrap_err();
    assert!(error.to_string().contains("'root'"), "{error:?}");

    let ui = json!({
        "components": [
            { "id": "root", "component": "Text" },
            { "id": "root", "component": "Text" },
        ]
    });
    let error = provider.render(&ctx(ui)).await.unwrap_err();
    assert!(error.to_string().contains("found 2"), "{error:?}");
}

// ----- simple render -----

#[tokio::test]
async fn render_wraps_the_declaration_into_three_envelopes() {
    let provider = provider(UiConfig::dev());
    let ui = json!({
        "theme": { "primaryColor": "#0a7cff" },
        "components": simple_ui()["components"],
        // the kernel already resolved the templates: a provider test hands it
        // the resolved data model, not the ${{ }} text
        "dataModel": { "amount": 800 },
    });
    let envelopes = provider.render(&ctx(ui)).await.unwrap();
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
    // the kernel's template answer rides the data model
    assert_eq!(envelopes[2]["updateDataModel"]["value"]["amount"], 800);
    assert_eq!(envelopes[2]["updateDataModel"]["path"], "/");
}

#[tokio::test]
async fn render_skips_the_data_model_when_there_is_none() {
    let provider = provider(UiConfig::dev());
    let ui = json!({
        "sendDataModel": false,
        "catalogId": "corp:widgets",
        "components": [{ "id": "root", "component": "Text" }],
    });
    let envelopes = provider.render(&ctx(ui)).await.unwrap();
    assert_eq!(envelopes.len(), 2);
    assert_eq!(envelopes[0]["createSurface"]["sendDataModel"], json!(false));
    assert_eq!(envelopes[0]["createSurface"]["catalogId"], "corp:widgets");
    assert!(envelopes[1]["updateComponents"].is_object());
}

// ----- passthrough -----

#[tokio::test]
async fn passthrough_validates_and_substitutes_the_placeholders() {
    let provider = provider(UiConfig::dev());
    let ui = json!({
        "envelopes": [
            { "version": "1.0", "deleteSurface": { "surfaceId": "{{surface}}" } },
            { "version": "1.0", "createSurface": { "surfaceId": "{{pid}}/{{tid}}", "catalogId": "corp:widgets" } },
        ]
    });
    let envelopes = provider.render(&ctx(ui)).await.unwrap();
    assert_eq!(envelopes[0]["deleteSurface"]["surfaceId"], "p1/t1");
    assert_eq!(envelopes[1]["createSurface"]["surfaceId"], "p1/t1");
    assert_eq!(envelopes[1]["version"], "1.0");
}

#[tokio::test]
async fn the_checklist_runs_on_every_passthrough_envelope() {
    let provider = provider(UiConfig::dev());
    let ui = json!({
        "envelopes": [
            {
                "version": "1.0",
                "deleteSurface": { "surfaceId": "p1/t1" },
                "createSurface": { "surfaceId": "p1/t1" },
            },
        ]
    });
    let error = provider.render(&ctx(ui)).await.unwrap_err();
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

#[tokio::test]
async fn a_data_source_answers_through_the_config_contract() {
    let url = serve(
        json!([{"name": "a"}, {"name": "b"}]).to_string(),
        "application/json",
        0,
    );
    let provider = provider(UiConfig::dev());
    let ui = json!({ "dataSource": { "items": { "url": url, "path": "/items" } } });
    let mut ctx = ctx(ui);
    ctx.args = Vars::new().with("parent", "dept-1");
    let value = provider.fetch_source(&ctx, "items").await.unwrap();
    assert_eq!(value[0]["name"], "a");
}

#[tokio::test]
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

    let provider = provider(UiConfig::dev());
    let ui = json!({
        "dataSource": { "children": {
            "url": "http://".to_owned() + &addr.to_string() + "/children?amount=${{ amount }}&parent=${{ args.parentId }}",
        } }
    });
    let local = ctx_with(ui, Vars::new().with("parentId", "dept-9"));
    let value = provider.fetch_source(&local, "children").await.unwrap();
    assert_eq!(value["parent"], "dept-9");
}

#[tokio::test]
async fn broken_data_sources_answer_caller_errors() {
    let provider = provider(UiConfig::dev());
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

#[tokio::test]
async fn the_egress_guard_refuses_private_hosts_by_default() {
    let url = serve(json!([]).to_string(), "application/json", 0);
    let strict = provider(UiConfig::default());
    let ui = json!({ "dataSource": { "items": { "url": url } } });
    let error = strict
        .fetch_source(&ctx(ui.clone()), "items")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("private address"), "{error:?}");

    let dev = provider(UiConfig::dev());
    let value = dev.fetch_source(&ctx(ui), "items").await.unwrap();
    assert!(value.is_array());
}

#[tokio::test]
async fn a_slow_answer_times_out_and_a_big_answer_is_refused() {
    let slow = serve(json!([]).to_string(), "application/json", 500);
    let provider = provider(UiConfig::dev());
    let ui = json!({ "dataSource": { "items": { "url": slow, "timeoutMs": 50 } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("request failed"), "{error:?}");

    let big = serve("x".repeat(2000), "application/json", 0);
    let ui = json!({ "dataSource": { "items": { "url": big, "maxBytes": 100 } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("the cap is"), "{error:?}");
}

#[tokio::test]
async fn a_non_json_answer_and_a_broken_body_are_refused() {
    let html = serve("<html>nope</html>".to_string(), "text/html", 0);
    let provider = provider(UiConfig::dev());
    let ui = json!({ "dataSource": { "items": { "url": html } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("not json"), "{error:?}");

    let broken = serve("not json".to_string(), "application/json", 0);
    let ui = json!({ "dataSource": { "items": { "url": broken } } });
    let error = provider.fetch_source(&ctx(ui), "items").await.unwrap_err();
    assert!(error.to_string().contains("invalid json"), "{error:?}");
}

#[tokio::test]
async fn methods_and_headers_validate() {
    let url = serve(json!(1).to_string(), "application/json", 0);
    let provider = provider(UiConfig::dev());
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

// ----- close -----

#[tokio::test]
async fn close_answers_the_surface_removal() {
    let provider = provider(UiConfig::dev());
    let empty = ctx(json!({}));
    let envelopes = provider.close(&empty).await.unwrap();
    assert_eq!(
        envelopes,
        vec![json!({"version": "1.0", "deleteSurface": {"surfaceId": "p1/t1"}})]
    );
}

// ----- engine e2e -----

#[tokio::test(flavor = "multi_thread")]
async fn the_plugin_drives_render_and_close_over_the_engine() {
    let url = serve(
        json!([{"name": "taxi"}, {"name": "hotel"}]).to_string(),
        "application/json",
        0,
    );
    let engine = acts::Engine::builder()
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
        let envelope: JsonValue = message.inputs.get(acts::ui::WIRE_ENVELOPE).unwrap();
        let options: Vars = message.inputs.get(acts::ui::WIRE_OPTIONS).unwrap();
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
                    let envelope: JsonValue = message.inputs.get(acts::ui::WIRE_ENVELOPE).unwrap();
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

#[tokio::test]
async fn lazy_sources_are_skipped_at_render_time() {
    // the lazy source points at a port nobody listens on: if the render
    // fetched it, the render would fail instead of answering two envelopes
    let provider = provider(UiConfig::dev());
    let ui = json!({
        "components": [{ "id": "root", "component": "Text" }],
        "dataModel": { "base": 1 },
        "dataSource": {
            "dead": { "url": "http://127.0.0.1:9/never", "lazy": true, "path": "/dead" },
        },
    });
    let envelopes = provider.render(&ctx(ui)).await.unwrap();
    // create + components + data (the non-empty static data model); the lazy
    // `dead` source never fetched, never merged
    assert_eq!(envelopes.len(), 3);
    let data = &envelopes[2]["updateDataModel"]["value"];
    assert_eq!(data["base"], json!(1));
    assert!(data.get("dead").is_none());
}

// ----- plugin lifecycle -----

#[test]
fn the_plugin_constructs_with_defaults_and_config() {
    let plugin = UiPlugin::new();
    let _configured = UiPlugin::with_config(UiConfig {
        allowed_hosts: vec!["corp.internal".to_string()],
        ..UiConfig::dev()
    });
    let _ = plugin;
}

#[test]
fn close_messages_map_the_three_outcomes() {
    let context = ctx(json!({}));
    let surface = "p/t";

    let ok = close_messages(Ok(vec![json!({"x": 1})]), PACKAGE_ID, surface, &context).unwrap();
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].state, MessageState::Completed);
    assert_eq!(ok[0].name, "close");
    assert_eq!(
        ok[0].inputs.get::<String>(acts::ui::WIRE_SURFACE).unwrap(),
        surface
    );

    // an empty answer and a failure both close silently: the engine's pump
    // must never see the close path panic
    assert!(close_messages(Ok(Vec::new()), PACKAGE_ID, surface, &context).is_none());
    assert!(
        close_messages(
            Err(acts::ActError::Action("boom".to_string())),
            PACKAGE_ID,
            surface,
            &context
        )
        .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn acts_that_never_rendered_keep_no_surface_record() {
    let engine = acts::Engine::builder()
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
    let engine = acts::Engine::builder()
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
