//! Live NATS tests for `acts-plugin-nats`.
//!
//! Requires a reachable NATS server: `ACTS_NATS_URL` (default
//! `nats://127.0.0.1:4222`). When no server responds the tests skip — keep
//! plain `cargo test` green without NATS. CI runs them against a NATS
//! service container.

use acts::{Config, Engine, Vars, Workflow};
use acts_acl::AclUsers;
use acts_plugin_nats::NatsPlugin;
use async_nats::Client;
use futures_util::StreamExt;
use serde_json::{Value as JsonValue, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

fn nats_url() -> String {
    std::env::var("ACTS_NATS_URL").unwrap_or_else(|_| "nats://127.0.0.1:4222".to_string())
}

/// Connect and fail fast when no server is reachable (skip marker).
async fn connect_or_skip() -> Option<Client> {
    let url = nats_url();
    match tokio::time::timeout(Duration::from_secs(2), async_nats::connect(&url)).await {
        Ok(Ok(client)) => Some(client),
        _ => {
            eprintln!("skip: no NATS server reachable at {url}");
            None
        }
    }
}

/// Write a temporary acts config with the given `[nats]` section text.
///
/// The file name carries the process id and a counter rather than a timestamp:
/// the live tests run in parallel threads, and two of them landing on one
/// timestamp (the clock is coarser than a nanosecond on every platform) would
/// have one read the file the other is still writing.
fn temp_config(nats_section: &str) -> (PathBuf, Config) {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "acts_nats_test_{}_{}.toml",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(
        &path,
        format!("[log]\ndir = \"acts-nats-test-log\"\nlevel = \"INFO\"\n\n{nats_section}"),
    )
    .unwrap();
    let config = Config::create(&path).unwrap();
    (path, config)
}

/// The engine with access control on — the default — and the store-backed
/// registry installed: it is a separate crate, so without it a bare engine
/// refuses every `acl:*` action, `acl:login` and `set_user` included. The
/// anonymous caller is refused everything either way.
async fn engine_with_nats(config: &Config) -> Engine {
    Engine::builder()
        .set_config(config)
        .with_user_acl()
        .add_plugin(&NatsPlugin::new())
        .start()
        .await
        .unwrap()
}

/// The same engine with access control explicitly off: the cases that use it
/// exercise the NATS action surface, so their caller must be unrestricted.
async fn engine_with_nats_unrestricted(config: &Config) -> Engine {
    Engine::builder()
        .set_config(config)
        .disable_acl()
        .add_plugin(&NatsPlugin::new())
        .start()
        .await
        .unwrap()
}

/// Deploy and start one assigned irq act, answering `(pid, tid)` from its
/// Created message. The channel is registered before the start, so the message
/// cannot be missed.
async fn start_assigned(engine: &Engine, id: &str) -> (String, String) {
    let workflow = Workflow::new().with_id(id).with_step(|step| {
        step.with_id("step1")
            .with_uses("acts.core.irq", Vars::new().with("key", "nats-act-test"))
            .with_owner("alice")
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let chan = engine.channel();
    chan.on_message(move |message| {
        let tx = tx.clone();
        async move {
            if message.state == acts::MessageState::Created && message.r#type == "step" {
                let _ = tx.send(message.inner().clone());
            }
        }
    });
    engine
        .executor(&acts::Principal::unrestricted())
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();
    let pid = engine
        .executor(&acts::Principal::unrestricted())
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap()
        .pid()
        .to_string();
    let created = rx.recv().await.expect("the act's Created message");
    (pid, created.tid)
}

/// Publish one action and await its reply; retries while the plugin's
/// actions subscription is still starting up.
async fn request_action(client: &Client, subject: String, payload: JsonValue) -> JsonValue {
    let payload = serde_json::to_string(&payload).unwrap();
    for _ in 0..20 {
        match tokio::time::timeout(
            Duration::from_secs(2),
            client.request(subject.clone(), payload.clone().into()),
        )
        .await
        {
            Ok(Ok(msg)) => return serde_json::from_slice(&msg.payload).unwrap(),
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    panic!("no reply from actions subject '{subject}'");
}

/// Each live test owns a distinct subject prefix: they share one broker and
/// run in parallel, so two engines subscribing to the same `<prefix>.cmd`
/// would answer each other's requests and fail on whichever engine answered.
#[tokio::test(flavor = "multi_thread")]
async fn snapshot_actions_over_nats() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    // This case exercises the NATS action surface, so the caller must be
    // unrestricted (the default acl would refuse an anonymous caller).
    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-snapshot-test\"\n");
    let engine = engine_with_nats_unrestricted(&config).await;

    // upsert
    let reply = request_action(
        &client,
        "acts-snapshot-test.cmd".to_string(),
        json!({
            "name": "snap:add",
            "seq": "req-1",
            "data": {
                "provider": "tenant-a",
                "vars": ["profile"],
                "timeout_ms": 1500,
                "secret": "registration-secret"
            }
        }),
    )
    .await;
    assert_eq!(reply["data"], json!(true));
    assert_eq!(reply["ack"], "req-1");
    let reply = request_action(
        &client,
        "acts-snapshot-test.cmd".to_string(),
        json!({"name": "snap:ls", "seq": "req-ls"}),
    )
    .await;
    assert_eq!(reply["data"][0]["provider"], json!("tenant-a"));

    // unknown action → err reply
    let reply = request_action(
        &client,
        "acts-snapshot-test.cmd".to_string(),
        json!({"name": "no:such", "seq": "x"}),
    )
    .await;
    assert_eq!(reply["ecode"], "not_found", "{reply}");
    assert_eq!(reply["err"], "no:such", "{reply}");
    assert_eq!(reply["data"], JsonValue::Null);

    // remove
    let reply = request_action(
        &client,
        "acts-snapshot-test.cmd".to_string(),
        json!({
            "name": "snap:rm",
            "seq": "req-2",
            "data": { "provider": "tenant-a", "secret": "registration-secret" }
        }),
    )
    .await;
    assert_eq!(reply["data"], json!(true));
    let reply = request_action(
        &client,
        "acts-snapshot-test.cmd".to_string(),
        json!({"name": "snap:ls", "seq": "req-ls2", "data": {"provider": "tenant-a"}}),
    )
    .await;
    assert_eq!(reply["data"], json!([]));

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// The NATS action path carries the assignment actions to the shared table:
/// transfer, delegate and undelegate run against the act without deciding it;
/// the decision still completes it afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn assignment_actions_over_nats() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-assign-test\"\n");
    let engine = engine_with_nats_unrestricted(&config).await;
    let (pid, tid) = start_assigned(&engine, "nats-act-actions").await;
    let subject = "acts-assign-test.cmd".to_string();

    let reply = request_action(
        &client,
        subject.clone(),
        json!({
            "name": "act:transfer",
            "seq": "t-1",
            "data": {"pid": &pid, "tid": &tid, "to": "bob", "expect_rev": 0}
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "transfer failed: {reply}");
    assert_eq!(reply["data"], JsonValue::Null);

    let reply = request_action(
        &client,
        subject.clone(),
        json!({
            "name": "act:delegate",
            "seq": "t-2",
            "data": {
                "pid": &pid,
                "tid": &tid,
                "delegatee": "carol",
                "expires_at": 1_761_000_000_000i64,
                "reason": "holiday"
            }
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "delegate failed: {reply}");

    let reply = request_action(
        &client,
        subject.clone(),
        json!({
            "name": "act:undelegate",
            "seq": "t-3",
            "data": {"pid": &pid, "tid": &tid}
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "undelegate failed: {reply}");

    let reply = request_action(
        &client,
        subject.clone(),
        json!({
            "name": "act:complete",
            "seq": "t-4",
            "data": {"pid": &pid, "tid": &tid, "rev": 3}
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "complete failed: {reply}");

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn engine_events_forwarded_to_nats() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    // no channel configuration: every message publishes to its
    // resource-mapped subject, and a consumer layers with wildcards
    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-events-test\"\n");
    let engine = engine_with_nats(&config).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut sub = client.subscribe("acts-events-test.evt.>").await.unwrap();
    let executor = engine.executor(&acts::Principal::unrestricted());
    let workflow = Workflow::new()
        .with_id("nats_event_demo")
        .with_rn("orders:eu")
        .with_step(|step| {
            step.with_id("step1")
                .with_uses_code("acts.app.javascript", r#"return { output: "done" };"#)
        });
    executor.model().deploy(&workflow, None).await.unwrap();
    executor
        .proc()
        .start(&workflow.id, Vars::new().with("pid", "natev1"))
        .await
        .unwrap();

    // at least one engine message arrives on the resource's subject
    let msg = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("timeout waiting for an engine event on nats")
        .expect("subscription ended");
    assert!(
        msg.subject.starts_with("acts-events-test.evt.orders.eu."),
        "the subject maps the resource: {}",
        msg.subject
    );
    let envelope: JsonValue = serde_json::from_slice(&msg.payload).unwrap();
    // publish-only: no delivery row, so no ack id on the envelope
    assert!(
        envelope["ack"].is_null(),
        "the event envelope carries no ack: {envelope}"
    );
    let data = envelope["data"]
        .as_object()
        .expect("event payload must be an object");
    assert!(data.contains_key("id"));
    assert_eq!(data["pid"], json!("natev1"));

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// A non-object `data` must be rejected over the wire, never reinterpreted as
/// empty options: empty options on `msg:clear` clear every error delivery.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_action_data_rejected() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-malformed-test\"\n");
    let engine = engine_with_nats_unrestricted(&config).await;

    for data in [json!([]), json!("msg:clear"), json!(7)] {
        let reply = request_action(
            &client,
            "acts-malformed-test.cmd".to_string(),
            json!({ "name": "msg:clear", "seq": "req-bad", "data": data }),
        )
        .await;
        assert_eq!(reply["ack"], "req-bad");
        assert_eq!(reply["data"], JsonValue::Null);
        assert!(
            reply["err"]
                .as_str()
                .unwrap_or_default()
                .contains("must be a JSON object"),
            "data={data} must be rejected: {reply}"
        );
    }

    // an object payload is still accepted
    let reply = request_action(
        &client,
        "acts-malformed-test.cmd".to_string(),
        json!({ "name": "msg:clear", "seq": "req-ok", "data": {} }),
    )
    .await;
    assert!(
        reply["err"].is_null(),
        "object data must be accepted: {reply}"
    );

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// The action payload's `token` is the credential over NATS (the broker
/// authenticates a connection, not a request): a payload without one is
/// refused, and a user only gets the actions it was granted. Credentials live
/// in the store, not in the config file, so the token is what `acl:login`
/// answers over this same subject.
///
/// The test uses its own subject prefix: several live tests run in parallel
/// against one broker, and two engines subscribing to the same `<subject>.cmd`
/// would answer each other's requests.
#[tokio::test(flavor = "multi_thread")]
async fn acl_enforced_over_nats() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let (path, config) = temp_config(
        r#"
        [nats]
        url = "nats://127.0.0.1:4222"
        subject = "acts-acl-test"
        "#,
    );
    let engine = engine_with_nats(&config).await;
    engine
        .acl()
        .set_user(&acts::UserSpec {
            name: "operator".to_string(),
            add_passwords: vec!["op-pass".to_string()],
            allow: Some(vec!["msg:clear".to_string()]),
            ..Default::default()
        })
        .await
        .unwrap();

    // login over the wire: the reply's token is what the actions below carry
    let reply = request_action(
        &client,
        "acts-acl-test.cmd".to_string(),
        json!({
            "name": "acl:login",
            "seq": "req-login",
            "data": { "user": "operator", "password": "op-pass" }
        }),
    )
    .await;
    let token = reply["data"]["token"]
        .as_str()
        .unwrap_or_else(|| panic!("acl:login must answer a token: {reply}"))
        .to_string();

    let reply = request_action(
        &client,
        "acts-acl-test.cmd".to_string(),
        json!({ "name": "msg:clear", "seq": "req-anon", "data": {} }),
    )
    .await;
    assert_eq!(reply["ecode"], "unauthenticated", "{reply}");
    assert!(
        reply["err"]
            .as_str()
            .unwrap_or_default()
            .contains("session token is required"),
        "a tokenless action must be told to log in: {reply}"
    );

    let reply = request_action(
        &client,
        "acts-acl-test.cmd".to_string(),
        json!({ "name": "model:rm", "seq": "req-denied", "data": { "id": "x" }, "token": token }),
    )
    .await;
    assert_eq!(reply["ecode"], "permission_denied", "{reply}");

    let reply = request_action(
        &client,
        "acts-acl-test.cmd".to_string(),
        json!({ "name": "msg:clear", "seq": "req-ok", "data": {}, "token": token }),
    )
    .await;
    assert!(
        reply["err"].is_null(),
        "an allowed action must run: {reply}"
    );

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// A busy actions subject must not turn into unbounded work: past
/// `max_in_flight` an action is refused to its caller instead of being started,
/// and every request is still answered — the caller never hangs, and never has
/// to guess whether its action ran.
///
/// The burst shares one reply inbox so the replies can be counted. With
/// `max_in_flight = 1` one admitted action (a store read) takes far longer than
/// the loop needs to pull the next message, so almost every message of the
/// burst is refused while the first one still runs.
#[tokio::test(flavor = "multi_thread")]
async fn actions_beyond_the_in_flight_bound_are_refused() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let subject = "acts-inflight-test.cmd".to_string();
    let (path, config) = temp_config(
        "[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-inflight-test\"\nmax_in_flight = 1\n",
    );
    let engine = engine_with_nats_unrestricted(&config).await;

    // wait for the actions subscription to be live: its reply must be a run,
    // not a refusal
    let reply = request_action(
        &client,
        subject.clone(),
        json!({"name": "model:ls", "seq": "req-warmup"}),
    )
    .await;
    assert!(
        reply["err"].is_null(),
        "the subscription must be live: {reply}"
    );

    let inbox = client.new_inbox();
    let mut replies = client.subscribe(inbox.clone()).await.unwrap();
    let burst = 256;
    for i in 0..burst {
        let payload = serde_json::to_vec(&json!({
            "name": "model:ls",
            "seq": format!("req-{i}"),
        }))
        .unwrap();
        client
            .publish_with_reply(subject.clone(), inbox.clone(), payload.into())
            .await
            .unwrap();
    }
    client.flush().await.unwrap();

    // every request of the burst answers: the refused ones with `err`, the
    // admitted ones with their action's result
    let mut answered: HashMap<String, JsonValue> = HashMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while answered.len() < burst && tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(2), replies.next()).await {
            Ok(Some(msg)) => {
                let reply: JsonValue = serde_json::from_slice(&msg.payload).unwrap();
                let seq = reply["ack"].as_str().unwrap().to_string();
                answered.insert(seq, reply);
            }
            _ => break,
        }
    }
    assert_eq!(
        answered.len(),
        burst,
        "every request must be answered, refused ones included"
    );

    let refused = answered
        .values()
        .filter(|reply| {
            reply["err"]
                .as_str()
                .unwrap_or_default()
                .contains("too many actions in flight")
        })
        .count();
    assert!(
        refused > 0,
        "a burst past max_in_flight must be refused instead of queued: {refused} of {burst} refused"
    );
    assert!(
        refused < burst,
        "an action under the bound must still run: {refused} of {burst} refused"
    );

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// One raw (non-JSON) publish to the actions subject with a reply inbox: the
/// plugin must answer it with an error envelope instead of dropping the
/// request — and must not treat the unparsable message as a run.
#[tokio::test(flavor = "multi_thread")]
async fn invalid_payload_is_answered() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let subject = "acts-invalid-test.cmd".to_string();
    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-invalid-test\"\n");
    let engine = engine_with_nats_unrestricted(&config).await;

    // warm up: the subscription is live once a well-formed request answers
    let reply = request_action(
        &client,
        subject.clone(),
        json!({"name": "model:ls", "seq": "warmup"}),
    )
    .await;
    assert!(reply["err"].is_null(), "{reply}");

    let inbox = client.new_inbox();
    let mut replies = client.subscribe(inbox.clone()).await.unwrap();
    client
        .publish_with_reply(subject, inbox, "not json".as_bytes().to_vec().into())
        .await
        .unwrap();
    client.flush().await.unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(5), replies.next())
        .await
        .expect("a malformed payload must be answered")
        .expect("the reply subscription is live");
    let reply: JsonValue = serde_json::from_slice(&msg.payload).unwrap();
    assert!(
        reply["err"]
            .as_str()
            .unwrap_or_default()
            .contains("invalid payload"),
        "a malformed payload must be refused: {reply}"
    );

    // and the same message without a reply inbox is simply dropped
    client
        .publish(
            "acts-invalid-test.cmd",
            "still not json".as_bytes().to_vec().into(),
        )
        .await
        .unwrap();
    client.flush().await.unwrap();
    // a following well-formed request is answered only after the malformed
    // one (no reply inbox) was consumed
    let reply = request_action(
        &client,
        "acts-invalid-test.cmd".to_string(),
        json!({"name": "model:ls", "seq": "after-malformed"}),
    )
    .await;
    assert!(reply["err"].is_null(), "{reply}");

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// A `msg:sub` over the command subject registers a channel the caller's
/// own credentials answer: deliveries publish to the subject the caller
/// named, filtered by its declared fields and authorized by its resource
/// grants — and `msg:unsub` ends the coverage.
#[tokio::test(flavor = "multi_thread")]
async fn subscription_command_registers_a_channel() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-sub-cmd-test\"\n");
    let engine = engine_with_nats_unrestricted(&config).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    // register: the caller names its inbox subject and the filters
    let reply = request_action(
        &client,
        "acts-sub-cmd-test.cmd".to_string(),
        json!({
            "name": "msg:sub",
            "seq": "sub-1",
            "data": {
                "client_id": "cli-1",
                "subject": "consumer.sub.evt",
                "rn": "orders:eu",
                "type": "*",
                "state": "*",
                "uses": "*"
            }
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "msg:sub failed: {reply}");
    assert_eq!(reply["data"], json!("system/cli-1"));

    let mut sub = client.subscribe("consumer.sub.evt").await.unwrap();
    client.flush().await.unwrap();

    let executor = engine.executor(&acts::Principal::unrestricted());
    let workflow = Workflow::new()
        .with_id("nats_sub_cmd_demo")
        .with_rn("orders:eu")
        .with_step(|step| {
            step.with_id("step1")
                .with_uses_code("acts.app.javascript", r#"return { output: "done" };"#)
        });
    executor.model().deploy(&workflow, None).await.unwrap();
    executor
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), sub.next())
        .await
        .expect("the registered channel forwards a message")
        .expect("the subscription is live");
    let envelope: JsonValue = serde_json::from_slice(&msg.payload).unwrap();
    assert!(envelope["data"].is_object(), "{envelope}");
    assert_eq!(envelope["data"]["rn"], json!("orders:eu"));

    // drain the rest of the run's deliveries (the run announces several
    // messages) so the silence check below cannot mistake a queued
    // pre-unsub delivery for a post-unsub one
    while tokio::time::timeout(Duration::from_millis(300), sub.next())
        .await
        .is_ok()
    {}

    // unsub: the caller gives the coverage up, no further delivery follows
    let reply = request_action(
        &client,
        "acts-sub-cmd-test.cmd".to_string(),
        json!({
            "name": "msg:unsub",
            "seq": "unsub-1",
            "data": { "client_id": "cli-1" }
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "msg:unsub failed: {reply}");

    let workflow = Workflow::new()
        .with_id("nats_sub_cmd_demo2")
        .with_rn("orders:eu")
        .with_step(|step| {
            step.with_id("step1")
                .with_uses_code("acts.app.javascript", r#"return { output: "done" };"#)
        });
    executor.model().deploy(&workflow, None).await.unwrap();
    executor
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap();
    let nothing = tokio::time::timeout(Duration::from_millis(800), sub.next()).await;
    if let Ok(Some(msg)) = nothing {
        panic!("an unsubscribed channel must stay silent: {}", msg.subject);
    }

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// A subscription registered over the command subject belongs to the
/// caller's own subject: two users naming the same client id get two
/// channels, and each channel's deliveries answer its owner's resource
/// grants — the scoped user's stream stays silent for a foreign-rn run.
#[tokio::test(flavor = "multi_thread")]
async fn subscription_subjects_are_gated_per_caller() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-subject-test\"\n");
    let engine = engine_with_nats(&config).await;
    for (name, password, patterns) in [
        ("u1", "u1-pass", vec!["acts:test:*".to_string()]),
        ("u2", "u2-pass", vec!["acts:test2".to_string()]),
    ] {
        engine
            .acl()
            .set_user(&acts::UserSpec {
                name: name.to_string(),
                add_passwords: vec![password.to_string()],
                allow: Some(
                    [
                        "model:deploy",
                        "proc:start",
                        "msg:ack",
                        "msg:sub",
                        "msg:unsub",
                    ]
                    .iter()
                    .map(|a| (*a).to_string())
                    .collect(),
                ),
                patterns: Some(patterns),
                ..Default::default()
            })
            .await
            .unwrap();
    }

    // each user logs in over the wire
    let mut tokens = std::collections::HashMap::new();
    for (user, pass) in [("u1", "u1-pass"), ("u2", "u2-pass")] {
        let reply = request_action(
            &client,
            "acts-subject-test.cmd".to_string(),
            json!({
                "name": "acl:login",
                "seq": format!("login-{user}"),
                "data": { "user": user, "password": pass }
            }),
        )
        .await;
        let token = reply["data"]["token"]
            .as_str()
            .unwrap_or_else(|| panic!("acl:login must answer a token: {reply}"))
            .to_string();
        tokens.insert(user.to_string(), token);
    }

    // the SAME client id for both users: the subject prefixes keep the two
    // channels apart
    for (user, subject) in [("u1", "consumer.u1.evt"), ("u2", "consumer.u2.evt")] {
        let reply = request_action(
            &client,
            "acts-subject-test.cmd".to_string(),
            json!({
                "name": "msg:sub",
                "seq": format!("sub-{user}"),
                "data": {
                    "client_id": "shared",
                    "subject": subject,
                    "rn": "*",
                    "type": "*",
                    "state": "*",
                    "uses": "*"
                },
                "token": tokens[user],
            }),
        )
        .await;
        assert!(reply["err"].is_null(), "{user} msg:sub failed: {reply}");
        assert_eq!(reply["data"], json!(format!("{user}/shared")));
    }

    // u2 deploys and starts a resource only u2 owns
    let model = Workflow::new()
        .with_id("nats-subject-gate")
        .with_rn("acts:test2")
        .with_step(|step| {
            step.with_id("step1")
                .with_uses_code("acts.app.javascript", r#"return { output: "done" };"#)
        });
    let reply = request_action(
        &client,
        "acts-subject-test.cmd".to_string(),
        json!({
            "name": "model:deploy",
            "seq": "deploy-1",
            "data": { "model": model.to_yml().unwrap() },
            "token": tokens["u2"],
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "deploy failed: {reply}");

    // the broker subscriptions must exist before the run emits: NATS core
    // drops a published message with no subscriber
    let mut u2_sub = client.subscribe("consumer.u2.evt").await.unwrap();
    let mut u1_sub = client.subscribe("consumer.u1.evt").await.unwrap();
    client.flush().await.unwrap();

    let reply = request_action(
        &client,
        "acts-subject-test.cmd".to_string(),
        json!({
            "name": "proc:start",
            "seq": "start-1",
            "data": { "id": "nats-subject-gate" },
            "token": tokens["u2"],
        }),
    )
    .await;
    assert!(reply["err"].is_null(), "start failed: {reply}");
    let pid = reply["data"]
        .as_str()
        .unwrap_or_else(|| panic!("proc:start must answer the pid: {reply}"))
        .to_string();

    // the owner's channel carries the run
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut seen_u2 = false;
    while !seen_u2 && tokio::time::Instant::now() < deadline {
        if let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(500), u2_sub.next()).await
        {
            let envelope: JsonValue = serde_json::from_slice(&msg.payload).unwrap();
            if envelope["data"]["pid"] == json!(pid) {
                seen_u2 = true;
            }
        }
    }
    assert!(seen_u2, "the owning subject's channel must carry the run");

    // the scoped caller's channel stays silent for the foreign resource
    let leak = tokio::time::timeout(Duration::from_millis(800), u1_sub.next()).await;
    if let Ok(Some(msg)) = leak {
        let envelope: JsonValue = serde_json::from_slice(&msg.payload).unwrap();
        panic!(
            "a subscriber scoped to acts:test:* must not see acts:test2: {}",
            envelope["data"]
        );
    }

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// An `rn`-less model publishes under the anonymous token (`_`): a
/// catch-all subscription still sees it, a resource-named one does not.
#[tokio::test(flavor = "multi_thread")]
async fn rnless_events_publish_under_the_anonymous_token() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-defaults-test\"\n");
    let engine = engine_with_nats_unrestricted(&config).await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut catch_all = client.subscribe("acts-defaults-test.evt.>").await.unwrap();
    // the SUB must reach the broker before the run's messages do
    client.flush().await.unwrap();

    let executor = engine.executor(&acts::Principal::unrestricted());
    let workflow = Workflow::new()
        .with_id("nats_defaults_demo")
        .with_step(|step| {
            step.with_id("step1")
                .with_uses_code("acts.app.javascript", r#"return { output: "done" };"#)
        });
    executor.model().deploy(&workflow, None).await.unwrap();
    executor
        .proc()
        .start(&workflow.id, Vars::new().with("pid", "natdefaults"))
        .await
        .unwrap();

    let msg = tokio::time::timeout(Duration::from_secs(5), catch_all.next())
        .await
        .expect("no event on the catch-all subscription")
        .expect("the subscription ended");
    assert!(
        msg.subject.starts_with("acts-defaults-test.evt._."),
        "an rn-less model publishes under _: {}",
        msg.subject
    );
    let envelope: JsonValue = serde_json::from_slice(&msg.payload).unwrap();
    assert!(envelope["data"].is_object(), "{envelope}");

    engine.close().await;
    std::fs::remove_file(&path).ok();
}

/// A broker that cannot be reached fails the engine start with the reason:
/// the plugin connects in `prepare`, so a refused connection is a start
/// failure that names the broker. Both credential shapes (token,
/// user/password) take the same path.
#[tokio::test(flavor = "multi_thread")]
async fn unreachable_broker_fails_the_start() {
    for credentials in [
        "token = \"secret\"\n",
        "username = \"u\"\npassword = \"p\"\n",
    ] {
        let (path, config) = temp_config(&format!(
            "[nats]\nurl = \"nats://127.0.0.1:1\"\n{credentials}"
        ));
        let err = match Engine::builder()
            .set_config(&config)
            .disable_acl()
            .add_plugin(&NatsPlugin::new())
            .start()
            .await
        {
            Ok(_) => panic!("an unreachable broker must fail the start"),
            Err(err) => err,
        };
        assert!(
            err.to_string().contains("nats://127.0.0.1:1"),
            "the failure must name the broker: {err}"
        );
        std::fs::remove_file(&path).ok();
    }
}

/// An access control whose `authenticate` always refuses: the shipped
/// registries answer a tokenless request with the anonymous principal, so a
/// caller the broker cannot authenticate has no other way to be refused.
#[derive(Debug)]
struct RefusingAcl;

impl RefusingAcl {
    fn failure() -> acts::AclError {
        acts::AclError::Unauthenticated("no such session".to_string())
    }
}

#[async_trait::async_trait]
impl acts::AccessControl for RefusingAcl {
    async fn load(&self, _store: std::sync::Arc<acts::Store>) -> acts::Result<()> {
        Ok(())
    }

    fn enabled(&self) -> bool {
        true
    }

    fn authenticate(
        &self,
        _token: Option<&str>,
    ) -> std::result::Result<acts::Principal, acts::AclError> {
        Err(Self::failure())
    }

    async fn login(
        &self,
        _user: &str,
        _password: &str,
    ) -> std::result::Result<acts::LoginTokens, acts::AclError> {
        Err(Self::failure())
    }

    async fn refresh(
        &self,
        _refresh_token: &str,
    ) -> std::result::Result<acts::LoginTokens, acts::AclError> {
        Err(Self::failure())
    }

    async fn logout(&self, _token: &str) -> acts::Result<bool> {
        Err(acts::ActError::Unauthenticated("no session".to_string()))
    }

    async fn set_user(&self, _spec: &acts::UserSpec) -> acts::Result<()> {
        Err(acts::ActError::Denied("not allowed".to_string()))
    }

    async fn del_user(&self, _name: &str) -> acts::Result<()> {
        Err(acts::ActError::Denied("not allowed".to_string()))
    }

    async fn user_names(&self) -> Vec<String> {
        Vec::new()
    }

    async fn get_user(&self, _name: &str) -> Option<JsonValue> {
        None
    }
}

/// A credential the ACL cannot resolve is refused to its caller as an error
/// envelope, whether or not the request named a reply inbox — and a message
/// without a reply is dropped after the refusal instead of wedging the loop.
#[tokio::test(flavor = "multi_thread")]
async fn unauthenticated_action_is_refused() {
    let Some(client) = connect_or_skip().await else {
        return;
    };

    let subject = "acts-refuse-test.cmd".to_string();
    let (path, config) =
        temp_config("[nats]\nurl = \"nats://127.0.0.1:4222\"\nsubject = \"acts-refuse-test\"\n");
    let engine = Engine::builder()
        .set_config(&config)
        .set_acl(std::sync::Arc::new(RefusingAcl))
        .add_plugin(&NatsPlugin::new())
        .start()
        .await
        .unwrap();

    // with a reply inbox: the refusal is answered
    let reply = request_action(
        &client,
        subject.clone(),
        json!({"name": "model:ls", "seq": "req-anon"}),
    )
    .await;
    assert_eq!(reply["ecode"], "unauthenticated", "{reply}");
    assert_eq!(reply["ack"], "req-anon");

    // without one: the message is still consumed (a following request gets
    // its own answer), so it cannot wedge the actions subscription
    client
        .publish(
            subject.clone(),
            serde_json::to_vec(&json!({"name": "model:ls"}))
                .unwrap()
                .into(),
        )
        .await
        .unwrap();
    client.flush().await.unwrap();
    let reply = request_action(
        &client,
        subject,
        json!({"name": "model:ls", "seq": "req-after"}),
    )
    .await;
    assert_eq!(reply["ack"], "req-after");

    engine.close().await;
    std::fs::remove_file(&path).ok();
}
