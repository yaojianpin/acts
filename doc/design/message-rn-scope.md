# Message-stream resource scoping (`rn` delivery gate)

Status: final (2026-11-29)
Scope: `crates/acts`, `crates/acts-acl`, `plugins/acts-plugin-grpc`,
`plugins/acts-plugin-web`
Related: `design/acl-security.md` (identity, sessions, `principal_of`),
`design/message.md` (message vocabulary), `design/ingress-security.md`
(subscription quotas)

## 1. Problem

A subscription is a read. The engine already prices it like one at open time
(`msg:sub`, an `@read` action), but after the stream is open every workflow
message reached every subscriber whose **self-declared** filters matched:

- user1 holds resource grants `acts.test.*` and subscribes with
  `type/state/uses = *`;
- user2 deploys and starts a model whose `rn` is `acts.test2`;
- user1's stream carried user2's run.

The channel filters (`ChannelOptions.r#type/state/uses/options`) are
client input: they narrow within what a caller may see, they never answer
what a caller may see. The `rn` grants that decide `model:deploy` and
`proc:start` (see `acl.rs` module doc) decided nothing about the stream —
a caller could not run a resource yet read every message about it.

The same held after a revoke: a live stream kept delivering to a user whose
grants had since been narrowed, disabled or deleted.

## 2. Decision

**A workflow message is delivered to a subscription channel only if the
subscribing subject's current policy admits the message's resource.**

The gate answers, per message and per channel, in this order:

| # | question | answer |
| --- | --- | --- |
| 1 | the act names the subject (`owner` or active `assignee`) | deliver |
| 2 | the subject is unknown, disabled or deleted | withhold |
| 3 | the principal is unrestricted (`@all`) | deliver |
| 4 | `message.rn` matches one of the subject's `rn` patterns | deliver |
| otherwise | (including an empty or missing `rn`) | withhold |

- **#1** is the act authority `ui:fetch` already grants: an assignment,
  remind or act delivery must reach its decision-maker across a resource
  boundary, or the act hangs on a decision its owner never hears about.
- **#2** fails closed: revocation is the store's user row (the same
  TTL-fresh header authentication reads, `user_of`), so another instance's
  disable/delete lands within `ACTS_ACL_HEADER_TTL_MS` — the window
  `acl-security.md` §10 accepts for every other read.
- **#4** is `ScopePolicy::allows_rn` semantics verbatim: `$subject`/
  `$ctx.<key>` substitution, Redis key-pattern matching, and an `rn`-less
  model visible to an unrestricted subject only — exactly what deploy and
  start require of the same resource. Old records without an `rn` (an
  earlier kernel wrote the row) are treated as `rn`-less: withheld from
  scoped subjects, never leaked.
- An engine whose ACL manages no users wires no gate: channel filters
  decide, as before. There are no subjects to leak from.

The declared filters still narrow on top of the gate — a `type = "step"`
subscription keeps receiving only steps; it just also stops receiving steps
of resources it does not own.

## 2.1 The declared `rn` filter

The declared filter set gains `rn` — the same glob over the message's
resource the policy granted — so a caller can layer within its grants:

- gRPC `MessageOptions.rn` (field 6), the Rust client's `ActsOptions.rn`,
  the web SSE `?rn=` query parameter, `acts msg sub --rn <glob>`, and the
  NATS bridge's per-channel `rn`;
- `ChannelOptions.rn` (default `*`), compiled into the channel's glob set
  and part of the persisted `chan_pattern`;
- a message without an `rn` (an old record) reads as the empty string, so
  only a catch-all keeps it — consistent with the gate's rule.

The order is fixed: the subject's policy decides first, the declared
filters then narrow. A declared `rn` can never admit a message the policy
withholds — the filter and the gate answer different questions
("what did I ask for" vs "what may I see"), and delivery requires both.

## 2.2 The `rn` format contract

An `rn` is **colon-separated segments of letters, digits, `_` and `-`**
(`orders:eu`, `app:billing:invoices`) — no globs, no whitespace, no other
punctuation. The workflow validator refuses anything else at the two
places a model enters the engine: `model:deploy` and the inline
`proc:start_from_model`. The contract is what makes the derived facts
guaranteed rather than hopeful:

- acl `patterns` (`orders:*`) match the name with Redis-style globs — a
  grant is a match, a resource is a name; the two never blur;
- the NATS event publisher maps `:` onto the broker's token separator
  (`orders:eu` → `orders.eu`), with the message level and state as the
  last two tokens (`orders.eu.step.created`), so a wildcard subscription
  layers by resource, level or state with no server-side configuration.
  The remaining former filters (`uses`, the custom `options` globs) are
  payload fields — a consumer narrows them on the payload it receives.

## 3. Where it answers

```text
Engine start (manages_users) ──► Emitter.msg_gate: MsgGate(subject, message)
    │
    ├─ Channel::deliver           online dispatch, ack or not, and every
    │                             redelivery (retry timer → emit_delivery)
    └─ DurableMessagePublisher    the ack delivery row is created only for
                                  an admitted channel, so no retry ever
                                  resurrects a withheld message
```

- The gate is wired once at start; delivery reads it per message (an `Arc`
  clone from the emitter), so a `setuser` mid-flight applies to streams that
  are already open.
- `Message.rn` is the fact the gate reads: stamped by the payload writers
  (act payload, task payload, the workflow lifecycle fact), stored on
  `Message` and the canonical row `data::Message` (additive field,
  serde default — no schema version bump), carried through
  `message_from_record` and the redelivery rebuild.
- A channel knows whether it is a caller's subscription:
  `Engine::subscription_channel(subject, options)` (`Channel::subscription`)
  marks it with the principal the transport authenticated. Unmarked
  channels — `engine.channel()`, `channel_with_options`, the packages'
  and plugins' own subscriptions, the NATS bridge — are engine-side reads
  and stay outside the gate. A transport that serves callers must build its
  streams here; the shipped gRPC and web transports do.
- The fetch-request path (`emit_req`) keeps its own gate: a snapshot
  request is authorized by the **provider identity** it names, not by the
  resource of the run that asks — the subscriber's sealed context must carry
  the same `provider`, so a subject may answer only for the provider it
  registered, even from a run it cannot run. UI envelopes ride that path to
  stay transient (no ack rows), but they are not provider requests:
  `envelope_messages` stamps the act's `rn` and its owner/assignee, and
  `Channel::deliver` applies the resource gate to `type: "ui"` exactly as to
  a workflow message. The owner/assignee rule keeps the act's
  decision-maker's render flowing; any other subscriber
  needs the run's `rn` grant.

## 4. Cost

One `Arc` clone and one TTL-cached store read per message per subscription
(`principal_of` → `user_of`, the same header every authentication reads),
plus the pattern match itself (`Principal::allows_rn`, no fresh policy
allocation). Messages are delivered to subjects that passed the same lookup
for their session anyway; the header TTL bounds extra reads.

## 5. Boundaries (deliberately out)

- `msg:ls` / `msg:get` still answer stored rows row-level unfiltered: a
  restricted caller with `@read` can list messages of foreign resources.
  The subscription gate closes the stream; row-level `rn` filtering for the
  message queries is the natural follow-up and needs a projection decision
  (`MessageInfo` gains `rn` or joins the model) — it does not ride this
  change.
- `msg:ack`/`msg:redo` authorize by action grants (`@execute`/`@write`),
  not per row.
- The NATS plugin publishes every workflow message to the broker on its
  resource-mapped subject (§2.2) — an engine-side read, no per-subscriber
  server configuration: who receives what on the broker is the broker's
  account model, not the engine's. A deployment that forwards the message
  stream to a broker trusts the broker side by construction; registered
  subscriptions (§7) are gated like every other caller read.

## 6. Persisted subscriptions

A transport stream dies with its connection (and with the process), but the
subscription does not: registering a caller's channel upserts a row in the
`channels` collection — the channel key (`{subject}/{client_id}`), the
subject, the declared filters, the ack flag, and a registration timestamp.

- While the subscriber is absent (a dropped stream, a server restart), the
  durable publisher still matches the persisted copy and creates the
  channel's delivery rows; a live registration shadows its persisted twin.
- When the same channel key registers again, the retry timer hands the
  backlog over — the recovery the delivery-row design already promised,
  now triggered by the store rather than by the process's lifetime.
- `msg:unsub` is the only way a caller removes the coverage (a dropped
  stream keeps it — absence is the point). A row nobody resumed within 30
  days is swept at start.
- The delivery gate answers persisted copies by their subject like any
  other delivery: a revoke stops a subscription the subscriber is not even
  connected to.
- The read side: `msg:channels` pages the rows and `msg:channel {id}` reads
  one by its channel key — both `@read` actions (the CLI's `msg chans` /
  `msg chan <key>`), so an operator (or the subscriber itself) sees what is
  registered, with which filters and when it was last seen.

## 7. NATS: subject events and registered subscriptions

The NATS surface speaks the same two-tier design:

- **engine events** (§5's bridge, ungated): every message publishes to
  `{subject}.evt.<rn>.<type>.<state>` — resource, level and state are
  subject tokens, so a consumer layers with NATS wildcards on the broker;
  `uses` and the custom `options` are payload fields the consumer narrows
  on arrival. Fire-and-forget, no delivery rows.
- **registered subscriptions** (gated): a `msg:sub` envelope over
  `{subject}.cmd` — carrying the credential — registers a channel keyed
  `{principal}/{client_id}`, quota-checked, persisted (§6), ack-backed
  (`msg:ack` over the same command subject), whose deliveries publish to a
  caller-named subject after the message-delivery gate answers the
  caller's grants per message. This is the caller's own read, not the
  bridge: the same revocation, rn and TTL semantics as a gRPC stream.
