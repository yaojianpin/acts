# acts-plugin-nats

NATS server plugin for the acts workflow engine. It exposes the **same message
surface as `acts-plugin-grpc`** over NATS core with request/reply semantics:
remote systems send actions (including snapshot updates) and subscribe to
engine events — no gRPC needed.

## Usage

Register the plugin while building the engine. When the engine config has a
`[nats]` section, the plugin connects and starts its subscriptions:

```rust
use acts::Engine;

let engine = Engine::builder()
    .add_plugin(&acts_plugin_nats::NatsPlugin::new())
    .start()
    .await?;
```

The `acts-server` binary registers the plugin automatically as soon as its
config contains a `[nats]` section.

## Configuration

```toml
[nats]
url = "nats://127.0.0.1:4222"          # optional, default nats://127.0.0.1:4222
# token = "..."                         # token auth
# username = "u"                        # or user/password auth
# password = "p"
subject = "acts"                        # optional subject prefix, default "acts"
max_in_flight = 256                     # actions running at once (default 256)
                                        # 0 selects the default
```

`max_in_flight` bounds the actions running at once. Every message on the actions
subject used to be answered by a task of its own the moment it arrived, with
nothing bounding how many of them existed — so a publisher that kept the subject
busy (a retry loop, a bug, a hostile client) grew tasks, and the deploys,
process starts, store writes and outbound calls they run, for as long as it kept
publishing. Past the bound an action is refused to its caller instead of being
started:

```json
{ "name": "proc:start", "seq": "req-7", "ack": "req-7", "err": "too many actions in flight (256); retry later" }
```

Nothing is dropped silently: the refused caller is told, and it can retry —
the engine itself is never entered for it.

The default subject prefix is `acts`:

- actions are received on `acts.cmd`
- every workflow message is published on its resource-mapped event subject
  (see Events)

## Actions — request/reply

A remote publishes a JSON message to the actions subject (`acts.cmd`) and
waits for the reply on its NATS request inbox:

```json
{
  "name": "snap:add",
  "seq": "req-1",
  "data": {
    "provider": "tenant-a",
    "vars": ["profile"],
    "timeout_ms": 3000,
    "secret": "registration-secret"
  }
}
```

The plugin applies the action through the shared `acts::actions`
dispatch table (the same one the gRPC plugin uses — `proc:start`,
`model:deploy`, `act:*`, `msg:ack`, `evt:*`, …) and publishes the result back
to the request's reply subject:

```json
{ "name": "snap:add", "ack": "req-1", "data": true }
```

Failures reply with `err` filled (`data` is `null`); a message without a
reply subject is still executed but produces no reply.

```rust,ignore
let client = async_nats::connect("nats://127.0.0.1:4222").await?;

let cmd = serde_json::json!({
    "name": "snap:add",
    "seq": "req-1",
    "data": {
        "provider": "tenant-a",
        "vars": ["profile"],
        "timeout_ms": 3000,
        "secret": "registration-secret"
    }
});
let reply = client.request("acts.cmd", cmd.to_string().into()).await?;
let resp: serde_json::Value = serde_json::from_slice(&reply.payload)?;
assert_eq!(resp["data"], true);
```

Secure-variable removal uses `snap:rm` with `{ provider, secret }`; `snap:ls` lists the registrations and `snap:reply` answers a pending fetch.

## Events

Every workflow message is published to a subject mapped from the message
itself — no per-subscriber configuration. The subject is
`<prefix>.evt.<rn>.<type>.<state>`: the resource name is the `rn` contract
(colon-separated segments, `orders:eu`), read as NATS tokens
(`orders.eu`); the level (`step`, `workflow`, `branch`, `notice`,
`assignment`) and the state (`created`, `completed`, `error`, …) are the
last two tokens. A model without an `rn` publishes under `_`.

```text
acts.evt.orders.eu.step.created        a step's created message of orders:eu
acts.evt.orders.eu.workflow.completed  the run's completion
acts.evt._.step.none                   an intermediate state of an rn-less model
```

A consumer layers its subscription on the broker with NATS wildcards —
no server-side configuration:

```rust,ignore
client.subscribe("acts.evt.orders.>").await?;        // one resource subtree
client.subscribe("acts.evt.*.step.*").await?;        // a level, everywhere
client.subscribe("acts.evt.*.*.completed").await?;   // a state, everywhere
client.subscribe("acts.evt.>").await?;               // everything
```

The envelope is

```json
{
  "name": "<message name>",
  "seq": "<message id>",
  "data": { "...full message payload, e.g. type/state/pid/tid/rn/uses..." }
}
```

Publishing is fire-and-forget: NATS core is at-most-once, and no delivery
rows are created (the envelope carries no `ack`). A deployment that needs
persistence or redelivery builds a JetStream source on the event subjects.

### Registered subscriptions (`msg:sub` / `msg:unsub`)

A remote can also register a **caller's own subscription** over the command
subject — the credential-carrying, resource-gated counterpart of a gRPC
`OnMessage` stream. The request carries the same filter fields and names
the subject its deliveries publish to:

```json
{
  "name": "msg:sub",
  "seq": "sub-1",
  "data": {
    "client_id": "cli-1",
    "subject": "consumer.sub.evt",
    "rn": "orders:eu",
    "type": "*", "state": "*", "uses": "*"
  }
}
```

The reply answers the channel key (`"<principal>/<client_id>"`). From then
on every matching workflow message publishes to `consumer.sub.evt` as

```json
{ "name": "<message name>", "ack": "<delivery id>", "data": { "...message..." } }
```

- the deliveries answer **the caller's own resource (`rn`) grants per
  message** — the same gate a gRPC subscription sits behind; a revoke
  (disable, delete, narrowed grants) stops them within the header TTL;
- the subscription is ack-backed: the engine stores deliveries and its
  retry timer re-sends unacked ones; the remote settles each with
  `msg:ack {id: <ack>}`;
- it persists across restarts and client absence (`msg:unsub` is the only
  way to drop it; rows unresumed for 30 days are swept);
- the subscription counts against the shared subscription quota
  (`[ingress] subscriptions`), and a re-registration of the same client id
  replaces its filters and delivery subject.

`msg:unsub` takes the `client_id` alone:

```json
{ "name": "msg:unsub", "seq": "unsub-1", "data": { "client_id": "cli-1" } }
```

An invalid or expired token is refused `unauthenticated` like every other
command; `msg:sub` also requires the caller to hold the `msg:sub` grant
(`@read`), and the subject field must be a publish target — dot-separated
tokens of letters, digits, `_` and `-`, no wildcards.

## Tests

The live tests (`tests/live.rs`, plus the acts-server wiring test) need a
running NATS server. They read the url from the `ACTS_NATS_URL` environment
variable (default `nats://127.0.0.1:4222`) and **skip automatically** when no
server is reachable, so plain `cargo test` stays green without NATS.

```bash
cargo test -p acts-plugin-nats --test live
cargo test -p acts-server --test nats
```

In GitHub Actions the NATS server is provided as a service container
(`nats:2`) with `ACTS_NATS_URL=nats://127.0.0.1:4222`, so the same tests run
against a real broker in CI.
