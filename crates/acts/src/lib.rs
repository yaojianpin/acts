//! A lightweight, fast, tiny, extensiable workflow engine
//!
//! [`Engine::builder`] starts an engine from a workflow model. The started
//! [`Engine`] owns its runtime, and the runtime owns the durable store and the
//! kernel that drives every run: a run is an aggregate in the store, and each
//! transition (an act's effect, a client action, a timer) is a commit against
//! that aggregate. The `procs`/`tasks`/`vars` rows are a read model projected
//! from the aggregates; `proc:get` answers from those rows, and its task read
//! re-projects a run whose rows lag its aggregate first.
//!
//! `cache_cap` bounds the runs in flight at once — runs started and not yet
//! terminal. A start beyond it is parked (its aggregate and `None` process row
//! exist, but it runs no hop) until a settled run frees a slot; the parked run
//! with the oldest `#created` stamp is admitted first. A negative value means
//! no bound.

//! Acts is a fast, lightweight, extensible workflow engine for workflows defined in YAML. It runs as an embedded Rust library or as a server, and it is durable by design: every run is a transactional aggregate, every state transition commits together with its outbox records, and an interrupted engine resumes exactly where its aggregate left off.
//!
//! Workflows are built from steps and branches. A step that declares a package (`uses`) performs the action; branch conditions select the path; joins, subflows, timers, human acts and message acts are part of the same kernel. The engine is message-driven: a run advances by claiming an operation, applying one deterministic transition, and committing the resulting aggregate and derived indexes — never by mutating an in-memory process object.
//!
//! ## Architecture
//!
//! `Engine::builder().start()` returns an `Engine` that owns one runtime and one kernel host. The runtime is layered:
//!
//! - **Kernel (`scheduler`)** — operations, claims, transition planning, outbox records and the run lifecycle (start, terminal, reclaim). One operation is one guarded commit: the aggregate, its appended log entry and the derived indexes move together or not at all.
//! - **Durable layer (`scheduler/durable`)** — each run is an aggregate family (head, base snapshot, append-only log window and recovery/outbox/ready indexes) behind the kernel's storage ports (`Storage` and `DocumentStore`). Reads take one consistent snapshot of the family; commits are guarded atomic batches; the log compacts online. The default is `acts-store`'s non-KV in-memory `MemoryStore`; `acts-store` also owns the SeaORM SQL backends (SQLite, Postgres) and the schema-to-KV layer over sled/RocksDB, plus a pid-consistent-hash `ShardedStore` over KV backends.
//! - **Runtime** — pid-keyed scheduler lanes, store-writer shards, and independent ready, recovery, outbox, cleanup and projection loops with bounded batches and their own health. In-memory queues are bounded and apply backpressure; the durable indexes are the overflow.
//! - **Read model** — `procs`, `tasks` and `vars` are a versioned projection of the aggregate. Every row records the revision it was derived from and is written conditionally, so a slow projection cannot overwrite a newer one; `proc:get` re-projects a lagging run before answering.
//!
//! A started run is one aggregate; a client action (`act:*`, `proc:*`) is re-planned against the aggregate loaded from the store. Recovery scans the same durable indexes, the outbox delivers at least once with claims and quarantine, and terminal cleanup reclaims the aggregate, its rows and its workdir. `cache_cap` bounds runs in flight: a start beyond it is parked durably (state `None`) and admitted when a slot frees.
//!
//! ## Key Features
//!
//! ### Fast
//!
//! - One operation, one commit: claim, plan, effect and derived indexes are one guarded batch.
//! - Consistent snapshot loads, a bounded decode cache, and an append-only log with online compaction.
//! - Pid-keyed scheduler lanes and store-writer shards run independent processes in parallel while preserving per-process order.
//! - Bounded in-memory queues with a durable overflow, so overload slows intake instead of losing work.
//! - Continuous measurement instead of a static table: the [performance and stress gates](#performance-and-stress-gates) publish throughput, latency and resource trends for every store.
//!
//! ### Lightweight
//!
//! - A single Rust library with no virtual machine and no mandatory broker; `Engine::builder().start()` is the whole setup.
//! - The default store is the non-KV in-memory `MemoryStore` (no persistence); durability is a backend choice in `acts-store` — SeaORM SQLite/Postgres or schema-to-KV sled/RocksDB — behind the same `Storage` port.
//! - One kernel host per engine with independent loops, bounded batches, and no resident object per completed run: finished runs are reclaimed.
//! - Optional layers — server, CLI, channels, packages and plugins — are separate crates; the core does not require them.
//!
//! ### Extensible
//!
//! - **Stores** — implement `Storage` for collection and aggregate-document storage, or implement `KvStore` for a key-value backend converted by the schema-to-KV layer (see `crates/acts-store/src`), or use the bundled memory, SQL and embedded backends.
//! - **Packages** — declare `uses` in YAML and implement effects in Rust, JavaScript, HTTP, shell or state; see `examples/custom_package` and `packages/`.
//! - **Plugins and channels** — gRPC, web and NATS integrations under `plugins/`, with delivery and transport seams in the kernel.
//! - **Control** — roles and principals via the `acl` feature (`UserAcl`), secure variables via the `snap` feature's provider registrations (`snap:add`) and the env resolver, expressions via `acts-expr`.
//!
//! ## Installation
//!
//! The easiest way to get the latest version of `acts` is to install it via `cargo`
//!
//! ```bash
//! cargo add acts
//! ```
//!
//! Building from source needs Rust 1.91 or newer: it is the floor every crate
//! promises (`rust-version` in each manifest, inherited from the workspace) and
//! what the current dependency graph already requires. CI builds that floor
//! (`1.91.0`) beside `stable`, and `rust-toolchain.toml` selects the stable channel
//! for a checkout.
//!
//! ## Documents
//! [`Chinese`](https://yaojianpin.github.io/acts/zh/)
//! [`English`](https://yaojianpin.github.io/acts/en/)
//!
//! ## Quickstart
//!
//! 1. Create and start the workflow engine with `Engine::builder().start()`.
//! 2. Load a yaml model to create a `workflow`.
//! 3. Deploy the model in step 2 by `engine.executor(&principal).model()`.
//! 4. Config events by `engine.channel()`.
//! 5. Start the workflow by `engine.executor(&principal).proc()`.
//!
//! ```rust,no_run
//! use acts::{Engine, Principal, Vars, Workflow};
//!
//! #[tokio::main]
//! async fn main() {
//!    let engine = Engine::builder().start().await.unwrap();
//!
//!    // create yaml workflow model
//!    let model = r#"
//!    id: my_model
//!    name: my model
//!    steps:
//!      - name: step 1
//!        uses: acts.transform.set
//!        params:
//!            a: 10
//!      - name: step 2
//!        uses: acts.app.javascript
//!        params: |
//!            return { data: a + 10 };
//!    "#;
//!    let workflow = Workflow::from_yml(model).unwrap();
//!
//!    // The executor acts for a caller: this one is the engine's own, which is
//!    // what an embedder that drives the engine itself passes. `Principal` is
//!    // also what a logged-in user's session token resolves to (see the
//!    // access-control chapter).
//!    let executor = engine.executor(&Principal::unrestricted());
//!    executor
//!        .model()
//!        .deploy(&workflow, None)
//!        .await
//!        .expect("fail to deploy workflow");
//!
//!    let mut vars = Vars::new();
//!
//!    // set the input value
//!    vars.set("a", 0);
//!
//!    // set the pid or auto generate by engine
//!    vars.set("pid", "w1");
//!
//!    // create channel to receive messages
//!    let chan = engine.channel();
//!
//!    chan.on_start(|e| async move {
//!        println!("start: {}", e.start_time);
//!    });
//!
//!    chan.on_message(|e| async move {
//!        println!("message: {:?}", e);
//!    });
//!
//!    chan.on_complete(|e| async move {
//!        println!("outputs: {:?} end_time: {}", e.outputs, e.end_time);
//!    });
//!
//!    chan.on_error(|e| async move {
//!        println!("error on proc id: {} model id: {}", e.pid, e.mid);
//!    });
//!
//!    // start workflow by model id
//!    executor
//!        .proc()
//!        .start(&workflow.id, vars)
//!        .await
//!        .expect("fail to start workflow");
//! }
//! ```
//!
//! ## Access control
//!
//! The executor answers for a caller, and every operation is decided through that
//! principal. The policy types live in this crate: `Principal` is the compiled
//! answer, `AccessControl` is the port the engine talks through (`Engine::acl()`
//! hands back the installed one), and `UserPolicy` — compiled by
//! `Principal::from_policy` — is the plain-data form of a user's grants.
//!
//! The shipped user registry is the `acl` feature: `UserAcl` keeps its users and
//! its login sessions in the engine's store, and installing it is one call on the
//! builder, through the `AclUsers` trait the feature ships:
//!
//! ```text
//! use acts::Engine;
//! use acts::AclUsers;
//!
//! let engine = Engine::builder().with_user_acl().start().await?;
//! ```
//!
//! (The registry exists only when the engine is built with the `acl` feature —
//! `acts = { features = ["acl"] }`; without it the crate carries no registry code
//! at all, so the snippet is not a doctest here.) A bare `Engine::builder().start()`
//! runs `AnonymousAcl`: no
//! users, no login, and the anonymous catalogue-only policy for every caller.
//! `EngineBuilder::disable_acl()` is the explicit opt-out, where every caller is
//! unrestricted. See the access-control chapter of the book for the actions, the
//! grant groups, the sessions and the CLI that drives the registry.
//!
//! ## Examples
//!
//! Please see [`examples`](https://github.com/yaojianpin/acts/tree/main/examples)
//!
//! ## Model Usage
//!
//! The model is a yaml format file. where there are different type of node, including [`Workflow`], [`Branch`], [`Step`].
//!
//!
//! ```yml
//! name: model name
//! # workflow default inputs vars
//! vars:
//!  - name: value
//!    value: 0
//!
//! # schema for inputs and outputs
//! inputs:
//!  - name: value
//!    title: Value
//!    desc:  Set value when starting workflow
//!    type: number
//!
//! # triggers to start the workflow
//! on:
//!  - id: event1
//!    kind: manual
//! # workflow steps
//! steps:
//!  - name: step 1
//!    # init with interrupt request to client
//!    # and make sure complete the action with 'list' var
//!    uses: acts.core.irq
//!
//!  - name: step 2
//!    # workflow branches to run by condition
//!    branches:
//!      - name: branch 1
//!        if: value > 100
//!        steps:
//!          - name: step 3
//!            uses: acts.core.msg
//!
//!      - name: branch 2
//!        if: value <= 100
//!        steps:
//!          - name: step 4
//!            uses: acts.core.parallel
//!            params:
//!              in: ${{ list }}
//!              acts:
//!                - uses: acts.core.irq
//!  - name: final step
//!
//! ```
//!
//! ### Vars
//!
//! In the [`Workflow`], you can set the `vars` to init the workflow vars.
//!
//! ```yml
//! name: model name
//! vars:
//!  - name: a
//!    value: 100
//!
//! steps:
//!  - name: step1
//!    uses: acts.app.javascript
//!    params: |
//!      // get the a variable
//!      let v = a + 100;
//!      // do somthing else
//! ```
//!
//! The vars can also be set by starting the workflow.
//!
//! ```rust,no_run
//! use acts::{Engine, Principal, Vars, Workflow};
//!
//! #[tokio::main]
//! async fn main() {
//!  let engine = Engine::builder().start().await.unwrap();
//!  let executor = engine.executor(&Principal::unrestricted());
//!
//!  let mut vars = Vars::new();
//!  vars.set("input", 3);
//!  vars.set("pid", "w2");
//!
//!  executor.proc().start("m1", vars).await.unwrap();
//! }
//! ```
//!
//! ### Options
//!
//! In the [`Workflow`], you can set the `exposes` to filter the outputs.
//!
//! ```yml
//! name: model name
//! exposes:
//!  - name: output_key
//! steps:
//!  - name: step1
//!    uses: acts.transform.set
//!    params:
//!      output_key: 100
//! ```
//!
//!
//! ### Steps
//!
//! Use `steps` to add step to the workflow
//!
//! ```yml
//! name: model name
//! steps:
//!  - id: step1
//!    name: step 1
//!  - id: step2
//!    name: step 2
//! ```
//!
//! For more acts example, please see [`examples`](https://github.com/yaojianpin/acts/tree/main/examples)
//!
//! #### step.catches
//!
//! Use the `catches` to capture the `step` error.
//!
//! ```yml
//! name: a catches example
//! id: catches
//! steps:
//!  - name: prepare
//!    id: prepare
//!    uses: acts.core.irq
//!  - name: step1
//!    id: step1
//!    uses: acts.core.irq
//!
//!    # catch the step errors
//!    catches:
//!      - name: catch step 1
//!        id: catch1
//!        uses: acts.core.irq
//!        if: $ecode() == "err1"
//!
//!      - name: catch step 2
//!        id: catch2
//!        uses: acts.core.irq
//!        if: $ecode() == "err2"
//!
//!  - name: final
//!    id: final
//! ```
//!
//! #### step.timeouts
//!
//! Use the `timeouts` to check the task time.
//!
//! ```yml
//! name: a timeout example
//! id: timeout
//! steps:
//!  - name: prepare
//!    id: prepare
//!    uses: acts.core.irq
//!
//!  - name: step1
//!    id: step1
//!    uses: acts.core.irq
//!
//!    # check timeout rules
//!    timeouts:
//!      # 1d means one day
//!      # triggers act2 when timeout
//!      - uses: acts.core.irq
//!        id: act2
//!        if: $cost_in('1d')
//!
//!      # 2h means two hours
//!      # triggers act3 when timeout
//!      - uses: acts.core.irq
//!        id: act2
//!        if: $cost_in('2h')
//!
//!  - name: final
//!    id: final
//! ```
//!
//! ### Branches
//!
//! Use `branches` to add branch to the step
//!
//! ```yml
//! name: model name
//! steps:
//!  - id: step1
//!    name: step 1
//!    branches:
//!      - id: b1
//!        if: v > 0
//!        steps:
//!          - name: step a
//!          - name: step b
//!      - id: b2
//!        else: true
//!        steps:
//!          - name: step c
//!          - name: step d
//!  - id: step2
//!    name: step 2
//! ```
//!
//! ### Join
//!
//! A step whose branches (or whose `acts.core.block{ mode: parallel }` /
//! `acts.core.parallel` acts) run together decides by one `join`: how many of the
//! children must complete before the step continues.
//!
//! ```yml
//! name: model name
//! steps:
//!  # any one vote completes the step; the votes still out are withdrawn
//!  - id: sign
//!    uses: acts.core.block
//!    params:
//!      mode: parallel
//!      join: any
//!      steps:
//!        - uses: acts.core.irq
//!          params:
//!            key: vote1
//!        - uses: acts.core.irq
//!          params:
//!            key: vote2
//!
//!  # the first 2 of N items complete the step (partial(40%) works the same way)
//!  - id: countersign
//!    uses: acts.core.parallel
//!    params:
//!      in: ${{ approvers }}
//!      join: partial(2)
//!      steps:
//!        - uses: acts.core.irq
//!          params:
//!            key: vote
//!
//!  # the client decides: one acts.core.decide request per settlement, answered
//!  # complete (pass) / fail (reject) / skip (defer)
//!  - id: board
//!    uses: acts.core.block
//!    params:
//!      mode: parallel
//!      join:
//!        action: countersign
//!        params:
//!          chair: chair
//!      steps:
//!        - uses: acts.core.irq
//!          params:
//!            key: vote
//! ```
//!
//! The join is `all` by default (every child must complete — a child failure
//! fails the step, the engine's original shape). `any` and `partial(...)` count
//! only the children really in the vote: a child its own guard skipped or the
//! client removed was never in it, and a failed vote is a vote against — the
//! container fails only when the threshold can no longer be reached
//! (`partial(n)` with `n` above the real children fails at the fan-out). A join
//! on a sequential shape (`acts.core.sequence`, `block{ mode: sequence }`) is
//! refused at start.
//!
//! ### Step rules
//!
//! Use `rules` to decide what a step does when its act starts. Each rule's `if`
//! is a condition over the step's variables and its resolved params; the first
//! condition that holds runs its `action`:
//!
//! - `error` (the default) fails the step before the act reaches a client, with
//!   `error.code = "validation_failed"` and the rule's own message — a `catches`
//!   handler picks it up like any other failure.
//! - `skip` drops the step and lets the flow continue (a concurrent-post approval
//!   where the same person holds both posts).
//! - `next`/`submit` start the act and apply the action as its first decision —
//!   automatic approval, with no `Created` request to a client; `abort`/`remove`
//!   close it the same way. `back`, `cancel` and `push` need a target or `uses` a
//!   rule does not carry and are refused.
//!
//! A condition that does not hold moves on to the next rule; when no rule fires,
//! the act starts normally. A condition that cannot be evaluated always fails the
//! step. The conditions run on the engine's environment, so `$parent` (the
//! previous flow execution's data) and `$root` (the workflow root's data) are
//! available alongside the other built-ins.
//!
//! ```yml
//! name: model name
//! steps:
//!  - id: review
//!    uses: acts.core.irq
//!    vars:
//!      - { name: amount, value: 0 }
//!      - { name: approver, value: u1 }
//!    params:
//!      key: review
//!    rules:
//!      - if: "amount <= 0"       # when it holds, the step fails
//!        message: amount must be positive
//!      - if: "$parent.approver == $root.director"
//!        action: skip            # concurrent post: drop this approval
//!      - if: "$root.amount <= $root.limit"
//!        action: next            # under the limit: approve automatically
//!      - "amount > 10000"        # shorthand: no custom message
//! ```
//!
//! For more acts example, please see [`examples`](https://github.com/yaojianpin/acts/tree/main/examples)
//!
//! The active backend is created externally and passed to
//! `EngineBuilder::set_store` — when unset, `acts-store`'s non-KV in-memory
//! `MemoryStore` is used. The storage contracts and every backend live in the
//! `acts-store` crate:
//!
//! ```bash
//! cargo add acts-store --features sqlite
//! ```
//!
//! ```rust,ignore
//! use acts::Engine;
//! use acts_store::SqliteStore; // or PostgresStore / SledStore
//! use std::sync::Arc;
//!
//! #[tokio::main]
//! async fn main() {
//!    let store = SqliteStore::open("data/acts.db").await.unwrap();
//!    let engine = Engine::builder()
//!        .set_store(Arc::new(store))
//!        .start()
//!        .await
//!        .unwrap();
//! }
//! ```
//!
//! Backends enabled by the matching `acts-store` feature:
//!
//! - `MemoryStore` — `acts-store`'s non-KV in-memory store, no persistence (default when unset)
//! - `SqliteStore` — `acts-store` feature `sqlite`, SeaORM-backed
//! - `PostgresStore` — `acts-store` feature `postgres`, SeaORM-backed
//! - `SledStore` — `acts-store` feature `sled`, schema-to-KV
//! - `RocksdbStore` — `acts-store` feature `rocksdb`, schema-to-KV
//! - `ShardedStore` — no feature; spreads process-owned KV keys over several of
//!   the KV backends above
//!
//! SQLite and Postgres make each commit durable before it returns. `SledStore`
//! applies writes immediately and flushes in the background every 50 ms;
//! `RocksdbStore` writes the WAL before returning and flushes on
//! `Storage::flush()`. A crash can lose the writes applied since the last
//! completed flush on either embedded backend; call `Storage::flush()` for an
//! explicit barrier (a graceful engine shutdown does).
//!
//! `ShardedStore` places a process's keys on one physical shard through a
//! pid consistent-hash ring (fixed 1024 virtual-node slots) and merges
//! ordered scans across shards. It bounds each shard's write pipeline and reports
//! that pressure through `Storage::saturated`, which the engine's store-writer
//! combines with its own backlog latch. `ShardedStore::rebalance` moves rows after
//! a shard is added or removed, and `Shard::draining` keeps a removed shard
//! readable until its rows have moved. A stable shard set can set
//! `[db] search_on_miss = false` to skip the migration fallback's all-shard scan
//! on a point-read miss; the default `true` keeps reads working while a
//! membership change is in flight. The database lease is a global row checked
//! on every write, so a multi-shard `acts-server` deployment requires
//! `[db] lease = false` (one server per shard set).
//!
//! Custom stores can be built by implementing `acts::Storage` (collections plus
//! the aggregate document family) and passed to `set_store`; key-value backends
//! can implement `acts::KvStore` and wrap it with `acts_store::KvStorage`, whose
//! guarded `batch` must be atomic — the exclusive database lease depends on it.
//!
//! ## Package
//!
//! Please see `examples/custom_package`.
//!
//! ## Acts-Server
//!
//! Create a acts-server to interact with clients based on grpc.
//! please see more from [`crates/acts-server`](https://github.com/yaojianpin/acts/tree/main/crates/acts-server)
//!
//! ## Client channels
//!
//! - rust https://github.com/yaojianpin/acts-channel
//! - python https://github.com/yaojianpin/acts-channel-py
//! - go https://github.com/yaojianpin/acts-channel-go
//!

mod acl;
mod builder;
pub mod caps {
    pub use crate::scheduler::shell::caps::Capability;
    pub use crate::scheduler::shell::caps::effect::{
        DefinitionBinding, EffectKey, EffectObservation, EffectOutcome, EffectRequest,
        EffectRunner, ResolvedEffect,
    };
    pub use crate::scheduler::shell::caps::services::CapServices;
}

/// The stable read surface of a running evaluation.
///
/// A port or package receives these values from the kernel; an embedder reads
/// them, but the kernel remains their only constructor. The surface is
/// deliberately narrower than the shell: it names the run/scope/task types a
/// port may inspect, not the internal handles they are built over.
pub mod runtime {
    pub use crate::scheduler::{Context, Scope, ScopeNode, ScopeSpec, ScopeTask, TaskState};
}

mod channel;
mod config;
mod engine;
mod env;
mod error;
mod event;
pub mod export;
mod ingress;
mod model;
mod package;
mod plugin;
mod scheduler;
mod signal;
#[cfg(feature = "snap")]
mod snap;
mod store;
#[cfg(any(test, feature = "test-utils"))]
pub mod testing;
/// The declared-UI request pipeline: the [`UiProvider`] abstraction, the
/// provider registry and the gated `ui:fetch`/`ui:data` forwards. The
/// dialects themselves are plugins (`acts-plugin-ui`); the `ui` feature
/// compiles this surface in (default) — `default-features = false` builds
/// an engine that carries no ui code at all.
#[cfg(feature = "ui")]
pub mod ui;
mod utils;
mod validator;

#[cfg(test)]
mod tests;

use parking_lot::RwLock;
use std::sync::Arc;

pub use acts_store::StoreError;

/// The engine crate's version (`CARGO_PKG_VERSION`) — what `sys:status`
/// reports as `version`, and what an external report (a benchmark, a
/// deployment probe) can label its numbers with without re-deriving it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use crate::scheduler::{Context, HealthState, SchedulerHealth};
#[cfg(feature = "acl")]
pub use acl::user::{
    ACCESS_TOKEN_TTL_SECS, ADMIN_PASSWORD_ENV, ADMIN_USER, AclOptions, AclSession, AclTombstone,
    AclUser, AclUsers, DEFAULT_ADMIN_PASSWORD, REFRESH_TOKEN_TTL_SECS, SessionState, UserAcl,
};
pub use acl::{
    ACTION_DISABLE_USER, ACTION_ENABLE_USER, ACTION_LOGIN, ACTION_LOGOUT, ACTION_LOGOUT_USER,
    ACTION_PING, ACTION_REFRESH, ACTION_SETUSER, ACTION_SUBSCRIBE, ACTION_WHOAMI, ANONYMOUS_ROLE,
    AccessControl, AclError, AnonymousAcl, AuthenticationResult, CATALOG_GROUPS, DisabledAcl,
    LoginTokens, Principal, ScopePolicy, UserPolicy, UserSpec, action_catalog,
    carries_own_credential,
};
#[cfg(feature = "ui")]
pub use acl::{ACTION_UI_DATA, ACTION_UI_FETCH, ACTION_UI_GET, ACTION_UI_PUBLISH, ACTION_UI_RM};
pub use builder::EngineBuilder;
pub use caps::Capability;
pub use config::{Config, ConfigLog, DEFAULT_LOG_MAX_FILES, MissingParamAction};
pub use engine::{EffectResolution, EffectUnknown, Engine, ShadowDeliveryAudit};
pub use env::{ActFunction, ActUserVar};
pub use error::{ActError, Error};
pub use event::{Action, Event, Message, MessageState};
pub use export::actions;
pub use export::error::{
    ExternalCode, ExternalError, INTERNAL_MESSAGE, new_correlation_id, safe_text,
};
pub use export::{
    CpuStatus, Executor, HealthStatus, LoopStatus, MemoryStatus, ProcessCounts, RunHandle,
    RunOutcome, StorageStatus, StoreWriterStatus, SystemStatus,
};
pub use ingress::{
    ActionPermit, AdmissionReject, Ingress, IngressConfig, Level, Metrics, ParsePermit, Profile,
    ProfileOverride, SecurityConfig, SubscriptionKey, SubscriptionLease, SubscriptionLimitsConfig,
    SubscriptionRegistry, SubscriptionReject, TRANSPORT_GRPC, TRANSPORT_NATS, TRANSPORT_WEB,
    class_of, resolve_level,
};
pub use model::*;
pub use package::{
    ActPackage, ActPackageCatalog, ActPackageDefinition, ActPackageRuntime, ActResource, ActRunAs,
};
pub use plugin::{
    ActPlugin, InflightCounter, InflightGuard, RunningTransport, ShutdownConfig,
    TransportDrainReport,
};
pub use signal::Signal;
#[cfg(feature = "snap")]
pub use snap::{
    DEFAULT_TIMEOUT_MS, MAX_NAME_BYTES, MAX_TIMEOUT_MS, MIN_TIMEOUT_MS, SnapProvider,
    SnapProviderSpec,
};
pub use store::*;
pub use tokio_util::sync::CancellationToken;
#[cfg(feature = "ui")]
pub use ui::{UiAccess, UiContext, UiProvider, UiRequest, UiSource};
pub type Result<T> = std::result::Result<T, ActError>;

impl From<acts_store::StoreError> for ActError {
    fn from(error: acts_store::StoreError) -> Self {
        match error {
            acts_store::StoreError::Store(message) => ActError::Store(message),
            acts_store::StoreError::Config(message) => ActError::Config(message),
            acts_store::StoreError::Convert(message) => ActError::Convert(message),
            acts_store::StoreError::LeaseHeld(message) => ActError::LeaseHeld(message),
            acts_store::StoreError::LeaseLost => ActError::LeaseLost,
        }
    }
}

pub(crate) use crate::scheduler::NodeKind;
#[cfg(test)]
pub(crate) use crate::scheduler::TaskState;
pub(crate) type ShareLock<T> = Arc<RwLock<T>>;
pub(crate) use package::Package;

pub use channel::{Channel, ChannelOptions};
