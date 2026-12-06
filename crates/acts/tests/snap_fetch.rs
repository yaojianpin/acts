#![cfg(all(feature = "acl", feature = "snap"))]

//! End-to-end secure-variable fetch: a provider registers through
//! `snap:add`, a workflow expression reads `$profile`, the engine emits a
//! `type: "req"` message carrying `{ name, scope, provider, token }`, the
//! req gate admits it only to the provider account whose context names that
//! provider, and the provider's `snap:reply` lands in the snap cache the act
//! reads.

use acts::AclUsers;
use acts::{ChannelOptions, Engine, Principal, UserSpec, Vars, Workflow, actions::apply_as};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

const TARGET: &str = "profile";
const PROVIDER: &str = "tenant-a";
const SECRET: &str = "registration-secret";

fn context(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

/// The engine with the store-backed user registry, the admin past its
/// initial-state password, and a provider account whose context names the
/// registered provider.
async fn engine_with_provider() -> (Engine, Principal, Principal) {
    let engine = Engine::builder()
        .with_user_acl()
        .set_store(Arc::new(acts::MemoryStore::new()))
        .start()
        .await
        .unwrap();

    engine
        .acl()
        .set_user(&UserSpec {
            name: "admin".into(),
            add_passwords: vec!["root-pw".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    let tokens = engine.acl().login("admin", "root-pw").await.unwrap();
    let admin = engine.acl().authenticate(Some(&tokens.token)).unwrap();

    // subscriptions are reads, `snap:reply` is a write; the context provider
    // is what the req gate compares against the message's `uses`
    engine
        .acl()
        .set_user(&UserSpec {
            name: "provider".into(),
            add_passwords: vec!["provider-pw".into()],
            allow: Some(vec!["@read".into(), "@write".into()]),
            context: Some(context(&[("provider", PROVIDER)])),
            ..Default::default()
        })
        .await
        .unwrap();
    let tokens = engine.acl().login("provider", "provider-pw").await.unwrap();
    let provider = engine.acl().authenticate(Some(&tokens.token)).unwrap();

    (engine, admin, provider)
}

/// The provider channel: answers every `req` it receives and counts the
/// replies it managed to land (and the ones refused).
fn serve_provider(engine: &Engine, provider: &Principal) -> (Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let replied = Arc::new(AtomicUsize::new(0));
    let denied = Arc::new(AtomicUsize::new(0));
    let chan = engine.channel_with_options(&ChannelOptions {
        id: provider.subject().to_string(),
        #[cfg(feature = "delivery")]
        ack: false,
        r#type: "req".into(),
        uses: PROVIDER.into(),
        ..Default::default()
    });
    let engine = engine.clone();
    let provider = provider.clone();
    let replied_in = replied.clone();
    let denied_in = denied.clone();
    chan.on_message(move |e| {
        let engine = engine.clone();
        let provider = provider.clone();
        let replied = replied_in.clone();
        let denied = denied_in.clone();
        async move {
            let msg = e.inner();
            if msg.r#type != "req" {
                return;
            }
            let params = msg.inputs.get::<Vars>("params").unwrap_or_default();
            // the provider's own authorization input: the business token
            let token = params.get::<String>("token").unwrap_or_default();
            if token != "token-op" {
                denied.fetch_add(1, Ordering::SeqCst);
                return;
            }
            let payload = Vars::new()
                .with("req_id", msg.id.clone())
                .with("data", Vars::new().with("uid", "who"));
            match apply_as(&engine, &provider, "snap:reply", payload).await {
                Ok(serde_json::Value::Bool(true)) => {
                    replied.fetch_add(1, Ordering::SeqCst);
                }
                Ok(_) => {
                    denied.fetch_add(1, Ordering::SeqCst);
                }
                Err(err) => {
                    eprintln!("reply refused: {err}");
                    denied.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
    });
    (replied, denied)
}

/// The act watcher: records the first `created` step message — its params
/// prove the fetch resolved before the params fill evaluated — plus the
/// pid/tid the completion action needs.
fn watch_act(
    engine: &Engine,
) -> Arc<std::sync::Mutex<Option<(String, String, serde_json::Value)>>> {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let chan = engine.channel_with_options(&ChannelOptions {
        id: "watcher".into(),
        #[cfg(feature = "delivery")]
        ack: false,
        r#type: "step".into(),
        state: "created".into(),
        ..Default::default()
    });
    let seen_in = seen.clone();
    chan.on_message(move |e| {
        let seen = seen_in.clone();
        async move {
            let msg = e.inner();
            if msg.uses.as_deref() == Some("acts.core.irq")
                && let Some(params) = msg.params()
            {
                let mut slot = seen.lock().unwrap();
                if slot.is_none() {
                    *slot = Some((msg.pid.clone(), msg.tid.clone(), params.to_value()));
                }
            }
        }
    });
    seen
}

fn fetch_workflow(id: &str, rn: &str) -> Workflow {
    Workflow::new().with_id(id).with_rn(rn).with_step(|step| {
        step.with_id("s1").with_uses(
            "acts.core.irq",
            Vars::new().with("p", "${{ $profile.uid }}"),
        )
    })
}

async fn register_provider(engine: &Engine, admin: &Principal, on_missing: &str, timeout: u64) {
    apply_as(
        engine,
        admin,
        "snap:add",
        Vars::new()
            .with("provider", PROVIDER)
            .with("vars", vec![TARGET.to_string()])
            .with("timeout_ms", timeout)
            .with("on_missing", on_missing)
            .with("secret", SECRET),
    )
    .await
    .unwrap();
}

/// One runner: `@execute` to start, and the owner context that carries the
/// provider and the business token the provider validates.
async fn add_runner(
    engine: &Engine,
    name: &str,
    password: &str,
    tenant: &str,
    provider: &str,
    token: &str,
) -> Principal {
    engine
        .acl()
        .set_user(&UserSpec {
            name: name.into(),
            add_passwords: vec![password.into()],
            allow: Some(vec!["@execute".into(), "msg:ack".into()]),
            patterns: Some(vec![format!("{tenant}:*")]),
            context: Some(context(&[
                ("provider", provider),
                ("token", token),
                ("tenant", tenant),
            ])),
            ..Default::default()
        })
        .await
        .unwrap();
    let tokens = engine.acl().login(name, password).await.unwrap();
    engine.acl().authenticate(Some(&tokens.token)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fetch_reaches_only_its_provider_and_the_reply_reaches_the_expression() {
    let (engine, admin, provider) = engine_with_provider().await;
    register_provider(&engine, &admin, "error", 2000).await;

    let (replied, _denied) = serve_provider(&engine, &provider);
    let seen = watch_act(&engine);

    let workflow = fetch_workflow("fetch-e2e", "t1:fetch");
    engine
        .executor(&admin)
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();

    let op = add_runner(&engine, "op", "op-pw", "t1", PROVIDER, "token-op").await;
    let handle = engine
        .executor(&op)
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let (pid, tid, params) = loop {
        let seen = seen.lock().unwrap().clone();
        if let Some(seen) = seen {
            break seen;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the act message never arrived"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(
        params.get("p"),
        Some(&json!("who")),
        "the expression read the fetched value; params={params:?} replied={} denied={}",
        replied.load(Ordering::SeqCst),
        _denied.load(Ordering::SeqCst)
    );

    apply_as(
        &engine,
        &admin,
        "act:complete",
        Vars::new().with("pid", &pid).with("tid", &tid),
    )
    .await
    .unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), handle.wait())
        .await
        .expect("the run settles")
        .unwrap();
    assert_eq!(outcome, acts::RunOutcome::Completed, "{outcome:?}");
    assert_eq!(replied.load(Ordering::SeqCst), 1);

    // the registration lists its provider and the variables it answers
    let rows = apply_as(&engine, &admin, "snap:ls", Vars::new())
        .await
        .unwrap();
    assert_eq!(rows[0]["provider"], json!(PROVIDER));
    assert_eq!(rows[0]["vars"], json!([TARGET]));
    engine.close().await;
}

/// A provider whose context names another provider is withheld by the req
/// gate: the request never reaches it, the fetch times out and — with
/// `on_missing = error` — the run fails instead of leaking the name.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_is_withheld_from_another_provider_and_the_run_fails() {
    let (engine, admin, provider) = engine_with_provider().await;
    register_provider(&engine, &admin, "error", 300).await;

    // the provider account subscribes to tenant-a but its context names
    // tenant-b, so the gate withholds the request
    engine
        .acl()
        .set_user(&UserSpec {
            name: "impostor".into(),
            add_passwords: vec!["impostor-pw".into()],
            allow: Some(vec!["@read".into(), "@write".into()]),
            context: Some(context(&[("provider", "tenant-b")])),
            ..Default::default()
        })
        .await
        .unwrap();
    let tokens = engine.acl().login("impostor", "impostor-pw").await.unwrap();
    let impostor = engine.acl().authenticate(Some(&tokens.token)).unwrap();
    let (replied, denied) = serve_provider(&engine, &impostor);
    let _seen = watch_act(&engine);

    let workflow = fetch_workflow("fetch-withheld", "t1:fetch");
    engine
        .executor(&admin)
        .model()
        .deploy(&workflow, None)
        .await
        .unwrap();

    let op = add_runner(&engine, "op2", "op2-pw", "t1", PROVIDER, "token-op").await;
    let handle = engine
        .executor(&op)
        .proc()
        .start(&workflow.id, Vars::new())
        .await
        .unwrap();

    let outcome = tokio::time::timeout(Duration::from_secs(15), handle.wait())
        .await
        .expect("the run settles")
        .unwrap();
    assert!(
        matches!(outcome, acts::RunOutcome::Errored { .. }),
        "the withheld fetch must fail the resolution, not leak: {outcome:?}"
    );
    assert_eq!(replied.load(Ordering::SeqCst), 0);
    assert_eq!(
        denied.load(Ordering::SeqCst),
        0,
        "the impostor must never even be asked"
    );
    // keep the original provider principal alive for symmetry; it never saw
    // the request either
    assert_eq!(provider.subject(), "provider");
    engine.close().await;
}
