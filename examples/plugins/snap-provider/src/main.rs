//! A secure (`snap`) variable provider over `acts-channel`.
//!
//! One binary plays the whole demo against an `acts-server` (127.0.0.1:10080):
//!
//! 1. as the admin, it seeds the cast — the provider account and three
//!    runners whose owner contexts name a provider, a business token and
//!    their tenant/unit/user — registers the provider through `snap:add`
//!    (`provider = "demo"`, `vars = ["profile"]`, a timeout, `on_missing` and
//!    a registration secret) and deploys a workflow reading `$profile`;
//! 2. as the provider account, it subscribes to the engine's fetch requests
//!    (`type: "req"`, `uses: "demo"`), validates the business `token` the
//!    request carries, and answers through `snap:reply` with the directory
//!    row that belongs to the scope's tenant/unit/user;
//! 3. as each runner, it logs in, starts the workflow and prints the profile
//!    the run sealed — alice and bob share a unit yet read different rows,
//!    alice in another unit reads another role set, carol is another tenant.
//!
//! The engine stores no value: the provider's answer lives only in the
//! evaluation that waited for it. The request params are exactly
//! `{ name, scope, provider, token }`; `scope` is the run owner's context
//! (`{ subject, tenant, unit, user }`), `provider` is the registration key
//! and `token` is the business credential the acts user was created with.
//!
//! Everything transport is `acts-channel`'s job, not this file's: login and
//! the bearer token on every request, refresh when the token expires, the
//! delivery acks that keep the server from replaying the feed, and the reply
//! round trip.
//!
//! Run against a server started next door. The example logs in as the
//! builtin `admin` and works on every store shape:
//!
//! - a store started **with** `ACTS_ADMIN_PASSWORD` — pass the same value to
//!   the example (`ACTS_ADMIN_PASSWORD`, default `admin-pass`);
//! - a store started **without** it — the builtin `admin` is in its initial
//!   state (documented default password `admin`, everything else refused):
//!   the example adopts it by setting its own password first;
//! - an existing store with another admin password — pass it via
//!   `ACTS_ADMIN_PASSWORD` (or `ACTS_ADMIN` for a non-`admin` name). The
//!   provider account is created by the example itself.
//!
//! ```text
//! ACTS_ADMIN_PASSWORD=admin-pass ACTS_DATABASE_URL=D:/tmp/acts-store cargo run -p acts-server
//! ACTS_ENDPOINT=http://127.0.0.1:10080 cargo run -p acts-example-plugin-snap-provider
//! ```
//!
//! Re-seeding is safe: every step is an upsert.

use std::time::Duration;

use acts::Result;
use acts_channel::{ActsChannel, ActsOptions, Vars};
use serde_json::{Value as JsonValue, json};

const TARGET: &str = "profile";
const MID: &str = "demo-profile";
/// The provider identity every runner context names (`context.provider`).
const PROVIDER: &str = "demo";
/// The registration secret `snap:add` stores (only its hash is kept).
const REGISTRATION_SECRET: &str = "demo-registration-secret";
/// The business token the provider validates; one per demo user.
const TOKEN_PREFIX: &str = "demo-token-";

/// How long one runner waits for the step message that carries its profile.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// One runner of the demo cast: its name, password, and the owner context
/// that composes its scope.
type Runner = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// The demo cast: each runner's owner context names its tenant, unit and
/// user — with no declared `scope` params on the registration, the run's
/// sealed owner context composes the scope key from these values.
const USERS: &[Runner] = &[
    (
        "alice",
        "alice-pass",
        &[("tenant", "t1"), ("unit", "u9"), ("user", "alice")],
    ),
    (
        "bob",
        "bob-pass",
        &[("tenant", "t1"), ("unit", "u9"), ("user", "bob")],
    ),
    (
        "carol",
        "carol-pass",
        &[("tenant", "t2"), ("unit", "u1"), ("user", "carol")],
    ),
];

/// The workflow the runners start: its one step's params carry the whole
/// profile the run sealed — exactly what the client prints below. The
/// `irq` step waits for its client, so the demo completes it (see
/// [`run_as`]).
const MODEL: &str = r#"
name: profile demo
id: demo-profile
rn: demo:profile
ver: 0.1.0
steps:
  - name: read profile
    uses: acts.core.irq
    params:
      profile: "${{ $profile }}"
"#;

fn endpoint() -> String {
    std::env::var("ACTS_ENDPOINT").unwrap_or_else(|_| "http://127.0.0.1:10080".to_string())
}

fn admin_credentials() -> (String, String) {
    (
        std::env::var("ACTS_ADMIN").unwrap_or_else(|_| "admin".to_string()),
        std::env::var("ACTS_ADMIN_PASSWORD").unwrap_or_else(|_| "admin-pass".to_string()),
    )
}

fn credentials() -> (String, String) {
    (
        std::env::var("ACTS_USER").unwrap_or_else(|_| "provider".to_string()),
        std::env::var("ACTS_PASSWORD").unwrap_or_else(|_| "provider-pass".to_string()),
    )
}

/// The builtin admin's documented default: a store started without
/// `ACTS_ADMIN_PASSWORD` creates it with this password and a flag that
/// refuses every action except its own password change.
const BUILTIN_ADMIN_PASSWORD: &str = "admin";

/// Log in, or panic naming the way out when the server refuses the
/// credential: the example's defaults only match a store seeded with them.
/// Pass the store's real credentials in `ACTS_ADMIN`/`ACTS_ADMIN_PASSWORD`
/// (admin) or `ACTS_USER`/`ACTS_PASSWORD` (provider).
async fn try_login(
    user: &str,
    password: &str,
) -> std::result::Result<ActsChannel, Box<dyn std::error::Error>> {
    ActsChannel::connect_with_password(&endpoint(), user, password).await
}

async fn login(user: &str, password: &str) -> ActsChannel {
    try_login(user, password).await.unwrap_or_else(|err| {
        panic!(
            "login as '{user}' failed: {err}\n  \
             the example's password defaults only match a store seeded with them; \
             set ACTS_ADMIN/ACTS_ADMIN_PASSWORD (admin), ACTS_USER/ACTS_PASSWORD \
             (provider) to the store's real credentials"
        )
    })
}

/// The provider's own profile directory: the rows the business system keeps,
/// keyed by the exact scope the engine asks for (`<tenant>/<unit>/<user>`,
/// the context keys the registration names, joined with `/`).
///
/// The point of the table is that answers differ per user and per scope —
/// compare `t1/u9/alice` and `t1/u9/bob` (same unit, two users), and
/// `t1/u9/alice` and `t1/u3/alice` (one user, two units, two role sets).
/// Real values come from the business system's store.
fn directory(scope: &str) -> Option<JsonValue> {
    match scope {
        "t1/u9/alice" => Some(json!({
            "uid": "alice",
            "name": "Alice Zhang",
            "email": "alice.zhang@t1.example.com",
            "roles": ["approver", "reviewer"],
            "tenant": "t1",
            "unit": "u9",
            "manager": "t1/u9/root",
        })),
        "t1/u9/bob" => Some(json!({
            "uid": "bob",
            "name": "Bob Li",
            "email": "bob.li@t1.example.com",
            "roles": ["approver"],
            "tenant": "t1",
            "unit": "u9",
            "manager": "t1/u9/alice",
        })),
        // the same alice, another unit: a narrower role set, another manager
        "t1/u3/alice" => Some(json!({
            "uid": "alice",
            "name": "Alice Zhang",
            "email": "alice.zhang@t1.example.com",
            "roles": ["reader"],
            "tenant": "t1",
            "unit": "u3",
            "manager": "t1/u3/root",
        })),
        // another tenant entirely: distinct claims
        "t2/u1/carol" => Some(json!({
            "uid": "carol",
            "name": "Carol Wang",
            "email": "carol.wang@t2.example.com",
            "roles": ["admin"],
            "tenant": "t2",
            "unit": "u1",
            "manager": "t2/u1/root",
        })),
        _ => None,
    }
}

/// A scope the directory does not know: provision the profile from the
/// scope's own segments, so every user and scope still reads its own row.
fn provision_for(scope: &str) -> JsonValue {
    let mut segments = scope.split('/');
    let tenant = segments.next().unwrap_or_default();
    let unit = segments.next().unwrap_or_default();
    let user = segments.next().unwrap_or_default();
    json!({
        "uid": user,
        "name": format!("{user} (provisioned for {tenant}/{unit})"),
        "email": format!("{user}@{tenant}.example.com"),
        "roles": ["approver"],
        "tenant": tenant,
        "unit": unit,
        "manager": format!("{tenant}/{unit}/root"),
    })
}

/// The scope key the directory is keyed by: `tenant/unit/user` from the
/// request's `scope` object.
fn scope_key(scope: &JsonValue) -> String {
    let segment = |name: &str| {
        scope
            .get(name)
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
    };
    format!(
        "{}/{}/{}",
        segment("tenant"),
        segment("unit"),
        segment("user")
    )
}

/// The answer for one fetch: the directory row, stamped with the fetch time.
/// The provider validates the business token first in [`serve_fetches`].
fn profile_for(scope: &JsonValue) -> JsonValue {
    let key = scope_key(scope);
    let mut profile = directory(&key).unwrap_or_else(|| provision_for(&key));
    profile["fetched_at"] = json!(epoch_millis());
    profile
}

fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
}

/// One account spec for `acl:setuser`: passwords, grants, resource
/// patterns and the owner context (provider/token/tenant/unit/user).
fn user_spec(
    name: &str,
    password: &str,
    allow: &[&str],
    patterns: &[&str],
    context: Option<JsonValue>,
) -> JsonValue {
    json!({
        "name": name,
        "add_passwords": [password],
        "allow": allow,
        "patterns": patterns,
        "context": context,
    })
}

/// The runner's owner context: provider, the business token and the
/// tenant/unit/user the provider keys its directory by.
fn context_object(context: &[(&str, &str)]) -> JsonValue {
    let mut map = serde_json::Map::new();
    map.insert("provider".to_string(), JsonValue::from(PROVIDER));
    let user = context
        .iter()
        .find(|(key, _)| *key == "user")
        .map(|(_, value)| *value)
        .unwrap_or_default();
    map.insert(
        "token".to_string(),
        JsonValue::from(format!("{TOKEN_PREFIX}{user}")),
    );
    for (key, value) in context {
        map.insert((*key).to_string(), JsonValue::from(*value));
    }
    map.into()
}

/// The operator half, once per server: the accounts, the variable's
/// registration and the workflow.
async fn seed() {
    let (admin, admin_password) = admin_credentials();
    // The store's builtin `admin` answers either the example's configured
    // password, or — when the server was started without
    // `ACTS_ADMIN_PASSWORD` — the documented default `admin` in its initial
    // state, which refuses every action except its own password change.
    // Either way: log in, set the example's password (the change ends the
    // initial state and kills the session), and log back in with it.
    let mut chan = match try_login(&admin, &admin_password).await {
        Ok(chan) => chan,
        Err(_) => login(&admin, BUILTIN_ADMIN_PASSWORD).await,
    };
    chan.send::<bool>(
        "acl:setuser",
        Vars::new().with(
            "user",
            json!({ "name": admin, "add_passwords": [admin_password] }),
        ),
    )
    .await
    .expect("adopt the builtin admin (acl:setuser)");
    let mut chan = login(&admin, &admin_password).await;

    let (provider, provider_password) = credentials();
    let mut specs = vec![
        // the provider: subscriptions are reads and `snap:reply` is a write;
        // its own context names the provider the fetch gate admits it for
        user_spec(
            &provider,
            &provider_password,
            &["@read", "@write"],
            &[],
            Some(json!({ "provider": PROVIDER })),
        ),
    ];
    for (user, password, context) in USERS {
        // a runner drives runs (`@execute`) and watches their messages
        // (`@read`); its context carries the provider the engine asks and the
        // business token the provider validates
        specs.push(user_spec(
            user,
            password,
            &["@read", "@execute"],
            &["demo:*"],
            Some(context_object(context)),
        ));
    }
    for spec in specs {
        chan.send::<bool>("acl:setuser", Vars::new().with("user", spec))
            .await
            .expect("acl:setuser");
    }

    // the registration names the provider, the variables it answers, the
    // fetch bound and the miss policy; the secret's hash guards updates and
    // removal. No value is stored.
    chan.add_snap(
        PROVIDER,
        vec![TARGET.to_string()],
        Some(3000),
        Some("error"),
        REGISTRATION_SECRET,
    )
    .await
    .expect("snap:add");

    chan.deploy(MODEL, None).await.expect("model:deploy");
    println!(
        "seeded: the provider, {} runners, the '{TARGET}' variable and '{MID}'",
        USERS.len(),
    );
}

/// The provider half: log in, subscribe to the engine's fetch requests and
/// answer each one with `snap:reply`.
async fn serve_fetches() {
    // `acts-channel` keeps the session on the client: login, the bearer
    // token on every request, refresh on expiry — no hand-rolled `acl:login`.
    let (user, password) = credentials();
    let mut chan = login(&user, &password).await;
    println!("logged in as '{user}' at {}", chan.url());

    // replies go out on a clone: the subscription callback is sync, so each
    // fetch request gets its own task with its own channel handle
    let replies = chan.clone();
    let subscription = chan
        .subscribe(
            "snap-provider",
            move |request| {
                // the fetch request carries `{ name, scope, provider, token }`
                let params = request.inputs.get::<Vars>("params").unwrap_or_default();
                let scope: JsonValue = params.get::<JsonValue>("scope").unwrap_or_default();
                let provider = params.get::<String>("provider").unwrap_or_default();
                let token = params.get::<String>("token").unwrap_or_default();
                let name = params.get::<String>("name").unwrap_or_default();
                let req_id = request.id.clone();

                // the provider's own authorization: the request must name it
                // and carry one of the business tokens it issued
                if provider != PROVIDER || !token.starts_with(TOKEN_PREFIX) {
                    eprintln!(
                        "fetch request {req_id} refused: provider '{provider}' / token '{}'",
                        if token.is_empty() {
                            "<missing>"
                        } else {
                            "<masked>"
                        }
                    );
                    return;
                }
                if name != TARGET {
                    eprintln!("fetch request {req_id} for unknown variable '{name}'");
                    return;
                }
                println!(
                    "fetch request {req_id} for '{}' (provider '{provider}')",
                    scope_key(&scope)
                );

                let mut chan = replies.clone();
                tokio::spawn(async move {
                    let data = Vars::from(profile_for(&scope));
                    match chan.reply_snap(&req_id, data).await {
                        Ok(reply) if reply.data == Some(true) => {
                            println!("profile for '{}' delivered", scope_key(&scope))
                        }
                        Ok(_) => println!("profile for '{}' not awaited", scope_key(&scope)),
                        Err(err) => eprintln!("reply for '{}' refused: {err}", scope_key(&scope)),
                    }
                });
            },
            |err| eprintln!("subscription fault: {err}"),
            &ActsOptions {
                r#type: Some("req".into()),
                // the fetch requests are addressed to this provider
                uses: Some(PROVIDER.to_string()),
                // a fetch request is transient — it never enters the ack
                // store, so there is nothing to settle (and the provider's
                // grants need no `msg:ack`)
                ack: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("subscribe to fetch requests");

    println!("serving profile fetches for '{TARGET}'…");
    // stay with the feed; a dropped subscription surfaces here instead of
    // leaving the provider silently deaf
    subscription
        .wait()
        .await
        .expect("the fetch-request feed ended");
}

/// One runner's story: log in, watch its run's step, start the workflow and
/// print the profile the run sealed from the provider's answer.
async fn run_as(user: &str, password: &str) {
    let mut chan = login(user, password).await;

    // the step message carries its params after the fill: the profile is in,
    // so the fetch sealed before the act ever started
    let (hits, mut hit) = tokio::sync::mpsc::unbounded_channel();
    let subscription = chan
        .subscribe(
            &format!("profile-demo-{user}"),
            move |message| {
                if message.r#type == "step"
                    && message.state == "created"
                    && let Some(params) = message.inputs.get::<Vars>("params")
                {
                    hits.send((message.pid.clone(), message.tid.clone(), params))
                        .ok();
                }
            },
            |err| eprintln!("subscription fault: {err}"),
            &ActsOptions {
                r#type: Some("step".into()),
                state: Some("created".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_else(|err| panic!("{user}: subscribe: {err}"));

    let pid = chan
        .start(MID, Vars::new())
        .await
        .unwrap_or_else(|err| panic!("{user}: start: {err}"))
        .data
        .unwrap_or_default();

    let (_, tid, params) = tokio::time::timeout(READ_TIMEOUT, hit.recv())
        .await
        .unwrap_or_else(|_| panic!("{user}: the step message never arrived"))
        .unwrap_or_else(|| panic!("{user}: the step feed ended"));

    println!("{user} started '{MID}' as {pid} — the profile its scope sealed:");
    let profile = params
        .get_value("profile")
        .cloned()
        .unwrap_or(JsonValue::Null);
    println!(
        "{}",
        serde_json::to_string_pretty(&profile).expect("print profile")
    );

    // the step waits for its client: completing it settles the run
    chan.complete::<()>(&pid, &tid, Vars::new())
        .await
        .unwrap_or_else(|err| panic!("{user}: complete: {err}"));
    drop(subscription);
    println!("{user}: run completed");
}

#[tokio::main]
async fn main() -> Result<()> {
    seed().await;

    // the provider must be serving before the first run fetches: its fetch
    // waits `timeout_ms` for a reply, then the run fails (`on_missing`)
    let provider = tokio::spawn(serve_fetches());

    // each runner logs in and reads its own scope's profile
    for (user, password, _) in USERS {
        run_as(user, password).await;
    }

    provider.abort();
    Ok(())
}
