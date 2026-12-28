//! The runtime itself: the composition root of the engine.
//!
//! [`Runtime`] wires the store (and its write-behind queue), the emitter, the
//! package registry, the schema cache, the snapshot registry and the shell —
//! the operation driver — together, and hosts the store-facing timers (schedule
//! triggers, delivery retries, snapshot TTL). It is the entry point every
//! serving path holds; the names a consumer outside the runtime may use are
//! re-exported from `mod.rs`.

#[cfg(feature = "delivery")]
use crate::data;
#[cfg(feature = "snap")]
use crate::scheduler::shell::SnapRegistry;
#[cfg(feature = "snap")]
use crate::snap::{SnapProvider, SnapProviderSpec};
use crate::{
    ActError, Action, Config, Package, Result, Vars, Workflow,
    env::Environment,
    event::{Emitter, ProcessGate},
    scheduler::{
        core::health::{CleanupMetrics, SchedulerHealth},
        shell::{ProcRead, TimerGuider, Workers, timers as shell_timers, validation::SchemaCache},
    },
    store::{Storage, Store, writebehind},
    utils::{self, LaneRouter, consts},
};

use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, instrument, warn};

#[derive(Clone)]
pub struct Runtime {
    config: Arc<Config>,
    env: Arc<Environment>,
    /// The durable store every read API and the kernel driver go through.
    store: Arc<Store>,
    /// The read model's write-behind queue: delivery rows and process
    /// removals are ordered per pid and must not run inline while an operation
    /// is in flight.
    writer: writebehind::StoreWriter,
    emitter: Arc<Emitter>,
    /// The live ack channels the durable message publisher writes delivery
    /// rows for before confirming an outbox record (see `event::targets`).
    #[cfg(feature = "delivery")]
    delivery_targets: Arc<crate::event::DeliveryTargets>,
    package: Arc<Package>,
    shutdown: CancellationToken,
    schema_cache: Arc<SchemaCache>,
    #[cfg(feature = "snap")]
    pub(crate) snapshots: Arc<SnapRegistry>,
    /// Serializes registration updates so a secret check and the store write
    /// it guards cannot interleave with a concurrent `snap:add`/`snap:rm`.
    #[cfg(feature = "snap")]
    snap_write: Arc<tokio::sync::Mutex<()>>,
    /// The fetch-on-demand single-flight coordinator (see `crate::snap`).
    #[cfg(feature = "snap")]
    fetches: crate::snap::SnapFetchRegistry,
    /// The declared-UI providers (`Step.ui`, see `crate::ui`).
    #[cfg(feature = "ui")]
    ui: Arc<crate::ui::UiRegistry>,
    /// The deterministic kernel host: it *is* the engine — it owns every
    /// started process (start, actions, effects, messages) and drives the operations
    /// over the aggregate documents, including the store-facing timers
    /// (`timer_guider`/`timer_guards`).
    workers: Arc<Workers>,
    /// The driver task's handle: `close` cancels the token and joins it before
    /// the writer drains, so a pass already in flight finishes first.
    driver: Arc<parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// The terminal-cleanup task's handle (spawned only outside tests).
    #[cfg(not(test))]
    cleanup: Arc<parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// `Runtime::close` is idempotent.
    closed: Arc<std::sync::atomic::AtomicBool>,
}

/// Tick the periodic timers run on under test — short enough that a test can
/// watch several ticks, and the one source of truth for tests that reason in
/// ticks.
#[cfg(test)]
pub(crate) const TEST_TICK_MS: u64 = 800;

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // named bindings and a mutable builder: `format_args!` temporaries
        // cannot live across the (possibly cfg-split) field statements
        let schema_cache = format!("<{} entries>", self.schema_cache.len());
        #[cfg(feature = "snap")]
        let snapshots = format!("<{} entries>", self.snapshots.len());
        let mut debug = f.debug_struct("Runtime");
        debug
            .field("config", &self.config)
            .field("env", &self.env)
            .field("emitter", &self.emitter)
            .field("package", &self.package)
            .field("schema_cache", &schema_cache);
        #[cfg(feature = "snap")]
        debug.field("snapshots", &snapshots);
        #[cfg(feature = "ui")]
        debug.field("ui", &self.ui);
        debug.field("health", &self.scheduler_health()).finish()
    }
}

impl Runtime {
    #[cfg(feature = "snap")]
    pub(crate) fn snap_registry(&self) -> Arc<SnapRegistry> {
        self.snapshots.clone()
    }

    /// Serializes `snap:add`/`snap:rm` registration writes.
    #[cfg(feature = "snap")]
    pub(crate) fn snap_write(&self) -> &tokio::sync::Mutex<()> {
        self.snap_write.as_ref()
    }

    /// The installed capabilities' keys (see [`crate::scheduler::shell::caps::Capability`]):
    /// what `sys:status` reports as the engine's `caps` list.
    pub fn caps(&self) -> Vec<String> {
        self.workers.caps()
    }

    /// The live ack-channel registry the durable message publisher consults.
    #[cfg(feature = "delivery")]
    pub(crate) fn delivery_targets(&self) -> &Arc<crate::event::DeliveryTargets> {
        &self.delivery_targets
    }

    /// The write-behind queue, for the timers' barriered removals.
    pub(crate) fn writer(&self) -> &writebehind::StoreWriter {
        &self.writer
    }

    pub fn new(config: &Config, store: Option<Arc<dyn Storage>>) -> crate::Result<Arc<Self>> {
        let runtime = Self::create(config, store, false)?;
        Ok(runtime)
    }

    /// A runtime whose driver is held at the start barrier until
    /// [`Self::open_startup`] (see the shell's `startup` module).
    ///
    /// The builder's start transaction builds one: `Engine::initialize`
    /// registers snapshots, plugins and packages, and a driver that ran before
    /// those commits would plan recovered operations against a half-built
    /// registry. A runtime built through [`Self::new`] is open from the start,
    /// so an embedder that drives the runtime directly keeps the old
    /// behaviour.
    pub(crate) fn new_gated(
        config: &Config,
        store: Option<Arc<dyn Storage>>,
    ) -> crate::Result<Arc<Self>> {
        Self::create(config, store, true)
    }

    /// Open the start barrier: the driver may claim, recover, deliver and
    /// clean up. Called once, by `Engine::initialize`, after every
    /// registration committed; a failed start closes the runtime instead, and
    /// the driver exits through the shutdown token without reading the store.
    pub(crate) fn open_startup(&self) {
        self.workers.open_startup();
    }

    pub fn env(&self) -> &Arc<Environment> {
        &self.env
    }

    pub fn emitter(&self) -> &Arc<Emitter> {
        &self.emitter
    }

    pub fn package(&self) -> &Arc<Package> {
        &self.package
    }

    pub(crate) fn schema_cache(&self) -> &Arc<SchemaCache> {
        &self.schema_cache
    }

    pub(crate) async fn package_definition(
        &self,
        uses: &str,
    ) -> crate::Result<Arc<crate::scheduler::shell::validation::CachedPackage>> {
        let store = self.store();
        self.schema_cache.package(&store, uses).await
    }

    pub fn store(&self) -> Arc<Store> {
        self.store.clone()
    }

    pub fn store_writer_depth(&self) -> usize {
        self.writer.depth()
    }

    pub fn store_writer_high_watermark(&self) -> usize {
        self.writer.high_watermark()
    }

    /// Whether the store write path is saturated and therefore refusing new
    /// work (a task's state write, or the outbox record standing in for it)
    /// until its backlog drains.
    pub fn store_writer_saturated(&self) -> bool {
        self.writer.saturated()
    }

    /// A committed transfer supersedes the deliveries of the act's previous
    /// assignment: the old owner's message must stop being ackable. The
    /// assignment's new revision is read back from the authoritative
    /// aggregate; a failure to project it is logged, never turned into a
    /// refusal of a transfer that already committed.
    #[cfg(feature = "delivery")]
    async fn settle_transfer_deliveries(&self, pid: &str, tid: &str) {
        let rev = match self.workers.assignment_rev(pid, tid).await {
            Ok(Some(rev)) => rev,
            Ok(None) => return,
            Err(error) => {
                warn!(pid, tid, error = %error, "reading the transferred assignment failed");
                return;
            }
        };
        if let Err(error) = self.store().supersede_task_deliveries(pid, tid, rev).await {
            warn!(pid, tid, rev, error = %error, "superseding the old assignment deliveries failed");
        }
    }

    /// Store one message's canonical row and one delivery row through the
    /// write-behind queue (see [`writebehind::store_delivery`]).
    #[cfg(feature = "delivery")]
    pub(crate) async fn store_delivery(
        &self,
        message: &crate::data::Message,
        delivery: &crate::data::Delivery,
    ) -> Result<bool> {
        writebehind::store_delivery(&self.writer, message, delivery).await
    }

    /// Global write-behind barrier — test visibility (a test that asserted on
    /// projected rows must see every queued write applied first).
    #[cfg(test)]
    pub(crate) async fn flush_writer(&self) -> Result<()> {
        self.writer.flush().await
    }

    /// Failure state of the store-facing background loops: consecutive failed
    /// ticks and the backoff window each is on (see [`SchedulerHealth`]). A
    /// loop whose store keeps failing is reported `Degraded` and skips ticks
    /// instead of polling the store at the full tick rate, so this is where a
    /// host reads *why* scheduled triggers are late or deliveries are not
    /// being re-sent. The kernel host owns every loop's guard — the four
    /// driver passes and the four timers — so it answers the whole state.
    pub fn scheduler_health(&self) -> SchedulerHealth {
        self.workers.scheduler_health()
    }

    /// The ready/timer pass's backlog and age gauges (A10).
    pub fn ready_metrics(&self) -> crate::scheduler::shell::ReadyMetrics {
        self.workers.ready_metrics()
    }

    /// The outbox retry pass's backlog and age gauges (A10).
    pub fn outbox_metrics(&self) -> crate::scheduler::shell::OutboxMetrics {
        self.workers.outbox_metrics()
    }

    /// The recovery scanner's backlog and counters (A10).
    pub fn recovery_metrics(&self) -> crate::scheduler::shell::RecoveryMetrics {
        self.workers.recovery_metrics()
    }

    /// The terminal-run cleanup's counters (see [`CleanupMetrics`]).
    pub fn cleanup_metrics(&self) -> CleanupMetrics {
        self.workers.cleanup_metrics()
    }

    /// The read model's counters and repair backlog (A5): rows applied,
    /// writes refused as stale, projection failures, repaired runs, and the
    /// gauge of runs whose rows are currently behind their aggregate.
    pub fn projection_metrics(&self) -> crate::scheduler::shell::ProjectionMetrics {
        self.workers.projection_metrics()
    }

    pub fn config(&self) -> &Arc<Config> {
        &self.config
    }

    /// The fetch-on-demand coordinator (single-flight per
    /// `(provider, name, scope)`).
    #[cfg(feature = "snap")]
    pub(crate) fn fetch_registry(&self) -> &crate::snap::SnapFetchRegistry {
        &self.fetches
    }

    /// The declared-UI providers (`Step.ui`, see `crate::ui`).
    #[cfg(feature = "ui")]
    pub fn ui_registry(&self) -> Arc<crate::ui::UiRegistry> {
        self.ui.clone()
    }

    /// Persist one provider registration and publish it to the in-memory
    /// registry. The registry is the authority for the secret check; the
    /// store write lands first so a restart replays exactly what a live
    /// engine serves.
    #[cfg(feature = "snap")]
    pub(crate) async fn add_snap_provider(&self, spec: SnapProviderSpec) -> Result<()> {
        crate::snap::add_provider(self, spec).await
    }

    /// Remove one provider registration after verifying its secret.
    #[cfg(feature = "snap")]
    pub(crate) async fn remove_snap_provider(&self, provider: &str, secret: &str) -> Result<()> {
        crate::snap::remove_provider(self, provider, secret).await
    }

    /// The persisted provider registrations, replayed on engine start.
    #[cfg(feature = "snap")]
    pub(crate) fn snap_providers(
        &self,
    ) -> Arc<dyn crate::store::DbCollection<Item = SnapProvider>> {
        self.store.collection()
    }

    pub async fn close(&self) {
        if self.closed.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.shutdown.cancel();
        // Cancel stops new work; joining proves the old work stopped. The
        // order is the durability order: the driver (which claims and
        // delivers), then the lanes (an in-flight operation finishes its
        // commit), then the cleanup task, and only then the writer drain, the
        // store flush and the emitter close. No store write can land after the
        // flush because no task that writes is still running.
        let driver = self.driver.lock().take();
        if let Some(handle) = driver {
            let _ = handle.await;
        }
        self.workers.join_lanes().await;
        #[cfg(not(test))]
        let cleanup = self.cleanup.lock().take();
        #[cfg(not(test))]
        if let Some(handle) = cleanup {
            let _ = handle.await;
        }
        // Let every queued write reach the backend before the durability
        // barrier: a store that flushes in the background (sled) would
        // otherwise leave the tail of the run only in its log buffer.
        let writer_started = std::time::Instant::now();
        self.writer.close().await;
        debug!(
            elapsed = ?writer_started.elapsed(),
            "store writer drained at shutdown"
        );
        let flush_started = std::time::Instant::now();
        if let Err(error) = self.store.flush().await {
            warn!(error = %error, "store flush at shutdown failed");
        }
        debug!(
            elapsed = ?flush_started.elapsed(),
            "store flushed at shutdown"
        );
        self.emitter.close();
        #[cfg(feature = "delivery")]
        self.delivery_targets.clear();
    }

    pub(crate) fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Start a workflow process.
    ///
    /// An externally supplied pid is unique within this runtime instance.
    /// Deployments that run multiple runtime instances against one store must
    /// enforce external pid uniqueness at their boundary.
    #[instrument(skip(self, model, options), fields(mid = %model.id, name = %model.name))]
    pub async fn start(self: &Arc<Self>, model: &Workflow, mut options: Vars) -> Result<String> {
        debug!("process starting");

        let mut proc_id = utils::longid();
        if let Some(pid) = &options.get::<String>(consts::PROCESS_ID) {
            // the pid will use as the proc_id
            proc_id = pid.to_string();

            // check external pid is valid
            if proc_id.is_empty() {
                return Err(ActError::Action(
                    "external process id cannot be empty".to_string(),
                ));
            }

            if proc_id.contains(consts::KEY_SEP) {
                return Err(ActError::Action(format!(
                    "external process id cannot contain '{}'",
                    consts::KEY_SEP
                )));
            }
        }
        // Restart discrimination. The aggregate is the pid's durable existence
        // record: a pid with an aggregate is taken, and only after the
        // authoritative batch removed it can the same pid start again. The
        // per-pid lifecycle lock makes that decision atomic with the cleanup:
        // a cleanup that already deleted the aggregate keeps the lock (and its
        // `reclaiming` mark) until the derived rows and workdir are gone, so a
        // new run cannot be created in the middle of the old run's residue
        // removal. No row family — and in particular no legacy `ops` row,
        // which L1 removes — participates in pid existence.
        let _lifecycle = self.workers.lock_lifecycle(&proc_id).await;
        let occupied = self.workers.exists(&proc_id).await? || self.workers.is_reclaiming(&proc_id);
        if occupied {
            return Err(ActError::Action(format!(
                "proc_id({proc_id}) is duplicated in running process list"
            )));
        }

        // The caller's authority travels inside the start options (sealed by
        // `Executor`), never as a model input: it is popped before anything
        // else reads the options, so it can neither fail an input schema nor
        // leak into the workflow's user vars.
        let owner = options.pop::<crate::ScopePolicy>(consts::PROC_OWNER);

        // validate the options
        if !model.inputs.is_empty() {
            model
                .inputs
                .validate(&(options.to_value()))
                .map_err(|err| {
                    ActError::Model(format!(
                        "model({}) inputs validation error: {}",
                        model.id, err
                    ))
                })?;
        }

        // The run's declaration is validated before anything durable exists:
        // the legacy start validated it while loading its process, and the
        // kernel import must refuse the same malformed models (ids, `next`
        // targets, triggers, `rn`) rather than seed an aggregate.
        let model = model.clone();
        model.valid()?;

        // The process directory root comes from the engine config, never from
        // the request: a caller can neither name the directory nor place a
        // run outside it. The directory lives exactly as long as the
        // process's durable rows — the sweeper removes it with them, and a
        // start that never became durable removes it itself (see
        // `Cache::abandon`).
        if let Some(root) = self.config.workdir() {
            prepare_workdir(&root, &proc_id)?;
        }

        // The kernel owns the run: the aggregate is its record from here on.
        // The model facts, the run's authority and its start inputs all seed
        // the aggregate; nothing is kept resident, and the durable read model
        // arrives with the row projection.
        let package = self.package.clone();
        let run_as = move |id: &str| package.get(id).map(|register| (register.meta)().run_as);
        // An unimportable model is refused here, not silently skipped.
        let spec = crate::scheduler::shell::ProcessSpec::from_workflow(&proc_id, &model, &run_as)?
            .with_owner(owner.clone().unwrap_or_default())
            .with_vars(&options);
        self.workers.start_process(&spec).await?;
        info!(pid = %proc_id, mid = %model.id, name = %model.name, "process started");
        Ok(proc_id)
    }

    /// The kernel host — the engine. The driver tests read it to inspect an
    /// aggregate; the serving paths hold the field directly, and the public
    /// reconciliation API (`Engine::effect_unknowns`/`resolve_effect`) needs
    /// the same aggregate view.
    pub(crate) fn workers(&self) -> &Arc<crate::scheduler::shell::Workers> {
        &self.workers
    }

    /// Operator audit for a database written by a build whose default outbox
    /// transport confirmed records without sending them (`receipt="shadow"`).
    /// Returns `(pid, record keys)` for the live runs whose read model still
    /// lists them; read-only, and bounded by the reconstructed proc rows (a
    /// reclaimed run has no aggregate left to inspect). The engine exposes the
    /// same answer as [`crate::Engine::shadow_deliveries`].
    pub(crate) async fn shadow_deliveries(&self) -> Result<Vec<(String, Vec<String>)>> {
        let page = self
            .store
            .procs()
            .query(&crate::query::Query::new())
            .await?;
        let mut found = Vec::new();
        for row in page.rows {
            let Some(snapshot) = self.workers.snapshot(&row.id).await? else {
                continue;
            };
            let keys = shadow_receipts(&snapshot);
            if !keys.is_empty() {
                found.push((row.id, keys));
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    /// The read model for one process. There is no resident object — a
    /// process's own record is the aggregate document and the rows are its
    /// projection, read straight from the store.
    ///
    /// The rows are projected from the aggregate, and a read is a *strong*
    /// read with respect to that projection: if the proc row's
    /// `source_revision` is behind the durable aggregate (a failed projection,
    /// a crash between commit and projection, an older database), the
    /// aggregate is re-projected synchronously before the rows are loaded.
    /// The aggregate is the authority; the rows never decide anything on
    /// their own. A repair that fails is queued and reported, and the read
    /// still returns the best row the store holds — callers can observe the
    /// gap through [`Self::projection_metrics`].
    pub(crate) async fn read_proc(self: &Arc<Self>, pid: &str) -> Result<Option<ProcRead>> {
        self.refresh_read_model(pid).await;
        crate::scheduler::shell::load_proc_rows(&self.store(), pid).await
    }

    /// The run's graph (`proc:graph`): the durable (materialized) model
    /// expanded over the aggregate's executions, in declaration order. The
    /// ids are the ones the run's messages carry as `nid`, and each executed
    /// node carries the message's `tid`, so a client renders the full flow
    /// and folds the message stream onto it; a fan-out appears once per item
    /// and a dynamic execution (a pushed act, a join request) under its
    /// creating execution. The import's virtual container is kind `block`
    /// (the declaration declares no such node), which the tree display folds
    /// into its parent step.
    pub(crate) async fn graph(&self, pid: &str) -> Result<crate::ProcessGraph> {
        self.workers.graph(pid).await
    }

    /// The on-demand half of the projection protocol (see [`Self::read_proc`]).
    async fn refresh_read_model(&self, pid: &str) {
        let Some(projector) = self.workers.projector() else {
            return;
        };
        let snapshot = match self.workers.snapshot(pid).await {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => return,
            Err(error) => {
                warn!(pid, error = %error, "read model refresh could not load the aggregate");
                return;
            }
        };
        let row_version = match self.store().procs().find(pid).await {
            Ok(Some(row)) => {
                crate::scheduler::core::model::transition_plan::ProcessVersion::decode(
                    &row.source_revision,
                )
            }
            Ok(None) => None,
            Err(error) => {
                warn!(pid, error = %error, "read model refresh could not read the proc row");
                return;
            }
        };
        if row_version.is_some_and(|version| version >= snapshot.version) {
            return;
        }
        match projector.project_repair(&snapshot).await {
            Ok(_) => projector.finish_repair(pid),
            Err(error) => {
                projector.enqueue_repair(pid);
                warn!(
                    pid,
                    error = %error,
                    "read model refresh failed; serving the rows already stored and queued a repair"
                );
            }
        }
    }

    #[instrument(skip(self, action), fields(pid = %action.pid, tid = %action.tid, event = ?action.event))]
    pub async fn do_action(self: &Arc<Self>, action: &Action) -> Result<()> {
        // The kernel serves the action: the aggregate is the record and
        // `apply_action` re-plans against its authoritative snapshot.
        let result = Self::workers_action(&self.workers, action).await;
        if result.is_ok() && matches!(&action.event, crate::event::EventAction::Transfer) {
            #[cfg(feature = "delivery")]
            self.settle_transfer_deliveries(&action.pid, &action.tid)
                .await;
        }
        result
    }

    /// Apply one action to `tid` — the shape a test's message handler calls
    /// (the wire `Action` is what production sends).
    #[cfg(test)]
    pub async fn do_action2(
        self: &Arc<Self>,
        pid: &str,
        tid: &str,
        action: crate::event::EventAction,
        options: crate::Vars,
    ) -> Result<()> {
        self.do_action(&Action::new(pid, tid, action, options))
            .await
    }

    /// Serve one client action through the kernel host. The kernel's messages
    /// are keyed by model node id, so the client's `tid` is already the
    /// execution's — no act-up-to-step resolution is involved. The action is
    /// planned against the aggregate's authoritative snapshot: an action that
    /// lands while the target is still propagating is refused with
    /// `ActionNotAllowed` and the client retries, exactly as the legacy
    /// resident check refused a non-resident process.
    async fn workers_action(
        host: &Arc<crate::scheduler::shell::Workers>,
        action: &Action,
    ) -> Result<()> {
        let kind = Self::kernel_kind(action)?;
        let inputs = Self::kernel_inputs(&action.options);
        // The business actor is a caller-declared option, separate from the
        // ACL subject: `$initiator`/`$actor` and the payload attribution read
        // it, while authorization keeps the authenticated subject.
        let actor = action
            .options
            .get::<String>(consts::ACT_ACTOR)
            .map(|actor| actor.trim().to_string())
            .filter(|actor| !actor.is_empty());
        host.apply_action_as(
            &action.pid,
            &action.tid,
            kind,
            inputs,
            crate::scheduler::shell::ActionAttribution {
                subject: action.subject.as_deref(),
                actor: actor.as_deref(),
                rev: action.rev,
                can_assign: action.can_assign,
                scope_policy: action.scope_policy.as_ref(),
            },
        )
        .await
    }

    /// Map a wire event to its kernel action. `Next` is the wire name of
    /// "complete"; `Push` and `Remove` are the countersign pair — a push creates
    /// a child act under the execution, a remove decides it `Removed`.
    ///
    /// The error action carries the *legacy* input names — `ecode` (required
    /// there, and what `$ecode()` reads from the task's data) and `message` —
    /// so a client's error means the same thing as it did on the legacy
    /// engine. A push's `uses` is the same kind of caller-correctable input:
    /// the legacy `dispatch_act` refused its absence before anything durable
    /// existed.
    pub(crate) fn kernel_kind(
        action: &Action,
    ) -> Result<crate::scheduler::core::commit::command::ActionKind> {
        use crate::event::EventAction as E;
        use crate::scheduler::core::commit::command::ActionKind as K;
        use crate::utils::consts as names;
        let kind = match action.event {
            E::Next => K::Complete,
            E::Submit => K::Submit,
            E::Back => K::Back,
            E::Cancel => K::Cancel,
            E::Abort => K::Abort,
            E::Skip => K::Skip,
            E::Error => {
                let Some(code) = action.options.get::<String>(names::ACT_ERR_CODE) else {
                    return Err(ActError::Action(format!(
                        "cannot find '{}' in options",
                        names::ACT_ERR_CODE
                    )));
                };
                K::Fail {
                    code,
                    message: action
                        .options
                        .get::<String>(names::ACT_ERR_MESSAGE)
                        .unwrap_or_default(),
                }
            }
            E::Push => {
                // An added-approvers push (`owners` + `mode`) needs no `uses`:
                // the kernel drives the approver chain for it. Its shape is
                // validated here so a caller-correctable refusal consumes
                // nothing.
                let approver_request = crate::scheduler::shell::ApproverRequest::from_inputs(
                    &Self::kernel_inputs(&action.options),
                )?;
                let uses = action.options.get::<String>("uses");
                if approver_request.is_none()
                    && uses.as_deref().unwrap_or_default().trim().is_empty()
                {
                    return Err(ActError::Action("cannot find 'uses' in act".to_string()));
                }
                K::Push
            }
            E::Remove => K::Remove,
            E::Transfer => {
                let to = action.options.get::<String>("to");
                if to.as_deref().unwrap_or_default().trim().is_empty() {
                    return Err(ActError::Action(
                        "cannot find 'to' in act:transfer".to_string(),
                    ));
                }
                K::Transfer
            }
            E::Delegate => {
                let delegatee = action.options.get::<String>("delegatee");
                if delegatee.as_deref().unwrap_or_default().trim().is_empty() {
                    return Err(ActError::Action(
                        "cannot find 'delegatee' in act:delegate".to_string(),
                    ));
                }
                K::Delegate
            }
            E::Undelegate => K::Undelegate,
            E::Remind => K::Remind,
        };
        Ok(kind)
    }

    /// The wire options as the kernel's decision inputs: text stays text,
    /// everything else rides its JSON rendering.
    pub(crate) fn kernel_inputs(options: &Vars) -> Vec<(String, String)> {
        options
            .iter()
            // The business actor is attribution, not act data: it rides the
            // durable action fact and never lands on the act's scope, where a
            // completing act would fold it into the parent and overwrite the
            // run's `$initiator`.
            .filter(|(key, _)| key.as_str() != consts::ACT_ACTOR)
            // A string input stays bare text: the push/act-control fields
            // (`uses`, `name`, `assign`, …) read these pairs as plain values.
            // Scope readers decode tolerantly — JSON when it parses, the
            // literal text otherwise (`root_variables`, `evaluate_scope_expr`)
            // — so a bare `dev box` still reaches the templates and guards.
            .map(|(key, value)| match value {
                serde_json::Value::String(text) => (key.clone(), text.clone()),
                other => (key.clone(), other.to_string()),
            })
            .collect()
    }

    /// Ack one delivery row (by its delivery id).
    #[cfg(feature = "delivery")]
    pub async fn ack(&self, id: &str) -> Result<()> {
        self.store
            .set_delivery(id, data::DeliveryStatus::Acked)
            .await
    }

    fn create(
        config: &Config,
        store: Option<Arc<dyn Storage>>,
        start_gated: bool,
    ) -> crate::Result<Arc<Runtime>> {
        // refuse a config that switches the runaway protections off
        config.validate()?;
        let env = Arc::new(Environment::new());
        // The durable store and its write-behind queue share one pid → lane
        // mapping with the scheduler's worker pool and the emitter's handler
        // gate: same hash, same lane count, so a process keeps one queue and
        // one execution lane.
        let router = Arc::new(LaneRouter::new(config.scheduler_workers()));
        let store = Arc::new(Store::new(store.unwrap_or_else(|| {
            Arc::new(crate::store::MemoryStore::new()) as Arc<dyn Storage>
        })));
        let writer = writebehind::StoreWriter::spawn(
            store.clone(),
            config.scheduler_workers(),
            config.store_writer_queue_cap(),
            router.clone(),
        );
        let process_gate = ProcessGate::with_router(router.clone());
        let emitter = Arc::new(Emitter::with_process_gate(process_gate));
        #[cfg(feature = "delivery")]
        let delivery_targets = Arc::new(crate::event::DeliveryTargets::new());
        let package = Arc::new(Package::new());
        let shutdown = CancellationToken::new();
        let schema_cache = Arc::new(SchemaCache::new());
        #[cfg(feature = "snap")]
        let snapshots = Arc::new(SnapRegistry::new());
        // The deterministic kernel host — the engine. It owns its own driver
        // task over the same key-value store, woken per operation, ticked for
        // recovery and outbox delivery, and it serves (starts, actions,
        // effects, messages). Its serve loop also ticks the runtime's
        // store-facing timers once the guider is attached below, so ONE
        // background task owns every store-reaching pass.
        let schedule = shell_timers::kernel_schedule(config);
        // The cleanup task below runs on its own cadence; the schedule is
        // moved into the driver task with the rest of the loops.
        #[cfg(not(test))]
        let cleanup_interval = schedule.cleanup;
        #[cfg(test)]
        let _ = schedule.cleanup;
        let (workers, wake_rx) = Workers::new_with_admissions(
            store.documents(),
            Workers::caps_from_config(config),
            config.max_node_run_times() as u64,
            // A timer's idle round is deferred by the ready/timer interval,
            // not by the recovery or outbox cadence (A10).
            schedule.ready.as_millis() as i64,
            config.scheduler_workers(),
            config.scheduler_queue_cap(),
            start_gated,
        );
        let runtime = Arc::new(Runtime {
            config: Arc::new(config.clone()),
            emitter,
            #[cfg(feature = "delivery")]
            delivery_targets,
            env,
            store,
            writer,
            package,
            shutdown,
            schema_cache,
            #[cfg(feature = "snap")]
            snapshots,
            #[cfg(feature = "snap")]
            snap_write: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(feature = "snap")]
            fetches: crate::snap::SnapFetchRegistry::new(),
            #[cfg(feature = "ui")]
            ui: Arc::new(crate::ui::UiRegistry::new()),
            workers,
            driver: Arc::new(parking_lot::Mutex::new(None)),
            #[cfg(not(test))]
            cleanup: Arc::new(parking_lot::Mutex::new(None)),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });

        // The driver seams: the host serves, so the effect runner (Func
        // packages execute for real) and the outbox transport (records become
        // engine messages) are attached to the serving host. The
        // process-lifecycle sink mirrors the legacy `on_proc` events.
        let host = &runtime.workers;
        host.attach_effect_runner(Arc::new(crate::scheduler::shell::PackageEffectRunner::new(
            runtime.clone(),
        )));
        #[cfg(feature = "ui")]
        host.attach_ui_registry(runtime.ui_registry());
        let emitter = runtime.emitter.clone();
        #[cfg(feature = "delivery")]
        let publisher = Arc::new(
            crate::scheduler::shell::caps::message::DurableMessagePublisher::new(
                runtime.store(),
                runtime.writer().clone(),
                runtime.delivery_targets.clone(),
                emitter.clone(),
            ),
        );
        #[cfg(not(feature = "delivery"))]
        let publisher = Arc::new(
            crate::scheduler::shell::caps::message::DurableMessagePublisher::new(runtime.store()),
        );
        host.attach_outbox_transport(Arc::new(
            crate::scheduler::shell::MessageForwarder::durable(
                move |msg: &crate::Message| emitter.emit_message(msg),
                publisher,
            ),
        ));
        let emitter = runtime.emitter.clone();
        host.attach_lifecycle_sink(Arc::new(
            crate::scheduler::shell::caps::lifecycle::FnLifecycleSink::new(
                "kernel.lifecycle",
                move |msg, event| match event {
                    crate::scheduler::shell::caps::lifecycle::ProcessEvent::Started => {
                        emitter.emit_start_event(msg)
                    }
                    crate::scheduler::shell::caps::lifecycle::ProcessEvent::Completed => {
                        emitter.emit_complete_event(msg)
                    }
                    crate::scheduler::shell::caps::lifecycle::ProcessEvent::Errored => {
                        emitter.emit_error(msg)
                    }
                },
            ),
        ));
        // The subflow hand-back fences on this: the child's channel events are
        // dispatched before the waiting parent continues, so the cross-process
        // causal order a subscriber reads matches the run's own (see
        // `caps::lifecycle::EventDrain`).
        let emitter = runtime.emitter.clone();
        host.attach_event_drain(Arc::new(
            crate::scheduler::shell::caps::lifecycle::FnEventDrain::new(move |pid, timeout| {
                let emitter = emitter.clone();
                let pid = pid.to_string();
                Box::pin(async move { emitter.drain(&pid, timeout).await })
            }),
        ));
        // The read model: every commit re-materializes the legacy
        // proc/task/vars rows from the aggregate, so the row-reading APIs
        // (`proc:get`/`task:get`/`msg:ls`, `Runtime::read_proc`) and the sweeper
        // (which reclaims a settled run's rows and directory) see the
        // kernel's runs exactly like the legacy engine's.
        host.attach_row_projector(Arc::new(crate::scheduler::shell::RowProjector::new(
            runtime.store(),
            runtime.writer.clone(),
            runtime.config().workdir(),
        )));
        // Branch predicates are decided on the engine's own environment
        // (the legacy `ctx.eval`: engine functions included) on a headless
        // task of the declaring model.
        host.attach_predicate_runner(Arc::new(
            crate::scheduler::shell::EnginePredicateRunner::new(runtime.clone()),
        ));
        // A human act's `assign.owner` resolves on the same headless scope
        // (and `fill_params` path) its params use.
        host.attach_assignment_resolver(Arc::new(
            crate::scheduler::shell::RuntimeAssignmentResolver::new(runtime.clone()),
        ));
        // The store-facing timers ride the host's serve loop: the trigger,
        // retry, snapshot and ready/recovery/outbox passes are ticks of the
        // one background task that reaches the store.
        let guider = Arc::new(TimerGuider::new(&runtime));
        host.attach_timers(guider.clone());
        // Every port the driver reaches is attached: only now does its task
        // exist. A spawn before the attaches would leave a window in which a
        // ready operation meets `effects: None` (completed without its
        // package) or the default shadow transport (recorded as delivered,
        // never sent) — and, more widely, the package registry is still being
        // filled by `Engine::initialize` (the start barrier holds the driver
        // there for a staged start).
        {
            let driver = runtime.workers.clone();
            let driver_shutdown = runtime.shutdown.clone();
            // Each control-plane loop runs on its own interval (A10); under
            // test every unset interval follows the short test tick, so a test
            // that waits for a message does not have to wait the production 15 s.
            let handle = tokio::spawn(async move {
                driver.serve(wake_rx, driver_shutdown, schedule).await;
            });
            runtime.driver.lock().replace(handle);
        }
        // Terminal cleanup is the exception: one page of finished runs is a
        // bulk operation whose cost grows with the backlog (and with a store
        // that is still draining the run's own projections), so it must not
        // hold the serve loop while the ready/recovery/outbox ticks wait
        // behind it. It owns a task of its own on the same interval and the
        // same health guard; the per-pid lifecycle/projection locks keep it
        // ordered against starts and commits exactly as before. Under test
        // the tick is a no-op and the suites drive `sweep_removable` directly,
        // so no per-runtime task is spawned there.
        #[cfg(not(test))]
        {
            let shutdown = runtime.shutdown.clone();
            let startup = runtime.workers.startup_gate();
            let handle = tokio::spawn(async move {
                // The cleanup reaches the store like the driver, so it waits
                // on the same barrier — and a close before the barrier opens
                // leaves it here, having read nothing.
                tokio::select! {
                    _ = startup.wait() => {}
                    _ = shutdown.cancelled() => return,
                }
                let mut ticker = tokio::time::interval(cleanup_interval);
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                // `interval` fires immediately; the boot pass already ran.
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        _ = ticker.tick() => {
                            tokio::select! {
                                _ = shutdown.cancelled() => break,
                                _ = guider.cleanup_tick() => {}
                            }
                        }
                    }
                }
            });
            runtime.cleanup.lock().replace(handle);
        }
        Ok(runtime)
    }

    /// One terminal-run cleanup pass: reclaim the durable state of finished
    /// runs, then delete their rows and workdirs. The pass itself lives with
    /// the timers ([`shell_timers`]) and runs on the host's serve loop; this
    /// entry is the test suites' explicit reclamation seam.
    #[cfg(test)]
    pub(crate) async fn sweep_removable(self: &Arc<Self>) -> Result<usize> {
        shell_timers::sweep_removable(self).await
    }
}

/// The runtime as a package hook sees it: the store it reads through, and a
/// start that reports its process id (see [`crate::package::ActPackageRuntime`]).
///
/// Implemented on `Arc<Runtime>`, not `Runtime`: [`Runtime::start`] needs a
/// shared handle, and this is the shape the hook's `&dyn ActPackageRuntime`
/// parameter coerces to at the call site.
#[async_trait::async_trait]
impl crate::package::ActPackageRuntime for Arc<Runtime> {
    fn store(&self) -> Arc<Store> {
        Runtime::store(self)
    }

    async fn start(&self, model: &Workflow, options: Vars) -> Result<String> {
        Runtime::start(self, model, options).await
    }
}

/// Materialize `<root>/<pid>` — the directory a process's filesystem access is
/// confined to — and return it.
///
/// The process id becomes a path segment here, so it must be one safe
/// component. An externally supplied pid is otherwise free-form (only the key
/// separator is rejected elsewhere, because it was previously only ever a
/// store-key part), and a pid like `../..` would place the process outside the
/// root it was given.
pub(crate) fn prepare_workdir(root: &std::path::Path, pid: &str) -> Result<std::path::PathBuf> {
    if !is_workdir_segment(pid) {
        return Err(ActError::Action(format!(
            "proc id '{pid}' cannot be used as a workdir name: it must be a single path component without '.' or '..'"
        )));
    }

    let dir = root.join(pid);
    std::fs::create_dir_all(&dir).map_err(|err| {
        ActError::Action(format!(
            "failed to create the process workdir {}: {err}",
            dir.display()
        ))
    })?;
    Ok(dir)
}

/// The outbox records a removed shadow transport confirmed without sending
/// (`receipt == "shadow"`), as one aggregate's record keys — the migration
/// audit's filter (see [`Runtime::shadow_deliveries`]).
pub(crate) fn shadow_receipts(
    snapshot: &crate::scheduler::core::commit::aggregate::ProcessSnapshot,
) -> Vec<String> {
    use crate::scheduler::core::outbox::records::OutboxState;

    snapshot
        .outbox
        .values()
        .filter(|record| {
            matches!(
                &record.state,
                OutboxState::Delivered { receipt }
                    if receipt.as_legacy() == Some("shadow")
            )
        })
        .map(|record| record.id.key.clone())
        .collect()
}

/// Whether `pid` is usable as a single directory name: non-empty, not `.` or
/// `..`, and containing no path separator, drive/stream colon, NUL or control
/// character. Engine-generated ids ([`crate::utils::longid`]) are alphanumeric
/// and pass unchanged.
fn is_workdir_segment(pid: &str) -> bool {
    !pid.is_empty()
        && pid != "."
        && pid != ".."
        && !pid.contains(['/', '\\', ':', '\0'])
        && !pid.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> Arc<Runtime> {
        Runtime::new(&Config::default(), None).unwrap()
    }

    /// The completion wire contract: the control fields read these pairs as
    /// plain values (a pushed act's `uses`/`name`/`assign` are bare), the
    /// business actor never lands on the act's scope, and the non-string
    /// values ride as their JSON text. The scope side decodes tolerantly —
    /// the regression for that lives in `ui::tests`
    /// (`ui_a_string_decision_input_reaches_the_next_act`).
    #[test]
    fn kernel_inputs_keep_strings_bare_and_drop_the_actor() {
        let options = crate::Vars::new()
            .with("answer", "dev box")
            .with("amount", 1234)
            .with("uses", "acts.core.irq")
            .with(consts::ACT_ACTOR, "alice");
        let inputs = Runtime::kernel_inputs(&options);
        let by_name = |name: &str| {
            inputs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        // bare text: the push/act-control readers compare these directly
        assert_eq!(by_name("answer"), Some("dev box"));
        assert_eq!(by_name("uses"), Some("acts.core.irq"));
        assert_eq!(by_name("amount"), Some("1234"));
        // attribution never lands on the act's scope
        assert!(by_name(consts::ACT_ACTOR).is_none());
    }

    #[cfg(feature = "snap")]
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn accessors_report_the_wired_components() {
        let runtime = runtime();
        let registry = runtime.snap_registry();
        assert_eq!(registry.len(), 0);
        runtime
            .add_snap_provider(
                SnapProviderSpec::new(
                    "t1",
                    vec!["profile".to_string()],
                    3000,
                    crate::MissingParamAction::Skip,
                    "secret",
                )
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(registry.len(), 1);
        assert!(registry.get("t1").is_some());
        assert_eq!(registry.list().len(), 1);
        assert!(registry.get("t1").unwrap().serves("profile"));

        let debug = format!("{runtime:?}");
        assert!(debug.contains("Runtime"));
        assert!(
            debug.contains("<1 entries>"),
            "the snapshot count is rendered"
        );
        assert!(debug.contains("health"));

        // The writer gauges and the loop metrics are readable straight away.
        let _ = runtime.store_writer_depth();
        let _ = runtime.store_writer_high_watermark();
        let _ = runtime.store_writer_saturated();
        let _ = runtime.ready_metrics();
        let _ = runtime.outbox_metrics();
        let _ = runtime.recovery_metrics();
        let _ = runtime.projection_metrics();
        let _ = runtime.cleanup_metrics();
        let _ = runtime.scheduler_health();
        let _ = runtime.config().scheduler_workers();

        runtime.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn the_runtime_wires_the_configured_scheduler_lanes() {
        let mut config = Config::default();
        config.data.scheduler_workers = Some(4);
        let runtime = Runtime::new(&config, None).unwrap();
        assert_eq!(runtime.workers().scheduler_lanes(), 4);
        runtime.close().await;
    }

    #[test]
    fn workdir_names_must_be_safe_segments() {
        let root = std::env::temp_dir().join(format!("acts-wd-{}", crate::utils::longid()));
        for pid in ["", ".", "..", "a/b", "a\\b", "c:", "a\0b"] {
            assert!(
                prepare_workdir(&root, pid).is_err(),
                "{pid:?} is not a single path component"
            );
        }
        let dir = prepare_workdir(&root, "run1").unwrap();
        assert!(dir.is_dir());
        // A pid already occupied by a file cannot be materialized.
        std::fs::write(root.join("occupied"), b"x").unwrap();
        let error = prepare_workdir(&root, "occupied").unwrap_err();
        assert!(error.to_string().contains("failed to create"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn an_error_action_requires_its_code_and_a_push_its_uses() {
        use crate::event::EventAction;

        let runtime = runtime();
        let error = runtime
            .do_action(&Action::new("pid", "tid", EventAction::Error, Vars::new()))
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(crate::utils::consts::ACT_ERR_CODE)
        );

        // A push without its act's `uses` is the caller-correctable refusal
        // the legacy `dispatch_act` answered with.
        let error = runtime
            .do_action(&Action::new("pid", "tid", EventAction::Push, Vars::new()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cannot find 'uses' in act"));
        runtime.close().await;
    }

    /// Wait until the run's aggregate says every execution settled.
    async fn wait_settled(runtime: &Arc<Runtime>, pid: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !runtime
            .workers()
            .process_completed(pid)
            .await
            .unwrap_or(false)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "run {pid} never settled"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The start barrier: a runtime built for a staged start keeps its driver
    /// off the store until the engine opens the gate. A run started while the
    /// gate is held is durable but untouched — no claim, no recovery, no
    /// delivery — and settles only after `open_startup`.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_held_startup_gate_keeps_the_driver_off_the_store() {
        let runtime = Runtime::new_gated(&Config::default(), None).unwrap();
        assert!(
            !runtime.workers().startup_gate().is_open(),
            "a staged start must hold the barrier"
        );
        let workflow = crate::model::Workflow::new()
            .with_id("wf-gated")
            .with_step(|step| step.with_id("s1"));
        let pid = runtime.start(&workflow, Vars::new()).await.unwrap();

        // The driver task exists; give it every chance to claim the run.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            !runtime
                .workers()
                .process_completed(&pid)
                .await
                .unwrap_or(false),
            "the driver must not drive a run before the barrier opens"
        );

        runtime.open_startup();
        wait_settled(&runtime, &pid).await;
        runtime.close().await;
    }

    /// A failed start closes a runtime whose barrier never opened: the driver
    /// leaves through the shutdown token without a single pass, so the run
    /// stays untouched and `close` does not wait for the gate.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn closing_a_held_runtime_stops_before_the_gate_opens() {
        let runtime = Runtime::new_gated(&Config::default(), None).unwrap();
        let workflow = crate::model::Workflow::new()
            .with_id("wf-aborted")
            .with_step(|step| step.with_id("s1"));
        let pid = runtime.start(&workflow, Vars::new()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        tokio::time::timeout(std::time::Duration::from_secs(5), runtime.close())
            .await
            .expect("close must not wait for a barrier that never opens");
        assert!(
            !runtime
                .workers()
                .process_completed(&pid)
                .await
                .unwrap_or(false),
            "an aborted start must not have driven the run"
        );
    }

    /// The plain constructor keeps its old semantics: the barrier is open, so
    /// an embedder driving the runtime directly still starts immediately.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_plain_runtime_starts_with_an_open_barrier() {
        let runtime = Runtime::new(&Config::default(), None).unwrap();
        assert!(runtime.workers().startup_gate().is_open());
        runtime.close().await;
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    #[test]
    fn an_error_action_carries_its_legacy_code_and_message() {
        use crate::event::EventAction as E;
        use crate::scheduler::core::commit::command::ActionKind as K;

        let options = Vars::new()
            .with(crate::utils::consts::ACT_ERR_CODE, "E1")
            .with(crate::utils::consts::ACT_ERR_MESSAGE, "boom");
        let kind = Runtime::kernel_kind(&Action::new("p", "t", E::Error, options)).unwrap();
        assert_eq!(
            kind,
            K::Fail {
                code: "E1".into(),
                message: "boom".into()
            }
        );

        // A missing message is an empty one, not a failure.
        let kind = Runtime::kernel_kind(&Action::new(
            "p",
            "t",
            E::Error,
            Vars::new().with(crate::utils::consts::ACT_ERR_CODE, "E2"),
        ))
        .unwrap();
        assert_eq!(
            kind,
            K::Fail {
                code: "E2".into(),
                message: String::new()
            }
        );
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    /// A reclaim mark left by an interrupted cleanup whose rows disappeared
    /// anyway must be cleared, so the pid is not blocked forever.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn a_reclaim_mark_without_rows_is_cleared() {
        let runtime = Runtime::new(&Config::default(), None).unwrap();
        let pid = format!("ghost-{}", crate::utils::longid());
        runtime.workers().begin_reclaim(&pid);
        assert!(runtime.workers().is_reclaiming(&pid));
        assert_eq!(runtime.sweep_removable().await.unwrap(), 0);
        assert!(
            !runtime.workers().is_reclaiming(&pid),
            "the mark is cleared once the rows are provably gone"
        );
        runtime.close().await;
    }

    /// A pid left marked by a failed cleanup whose rows are gone anyway is
    /// unmarked by the sweep, so it is not blocked forever.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn the_sweep_finishes_a_reclaiming_pid_without_rows() {
        let runtime = Runtime::new(&Config::default(), None).unwrap();
        runtime.workers().begin_reclaim("never-existed");
        assert!(runtime.workers().is_reclaiming("never-existed"));

        assert_eq!(runtime.sweep_removable().await.unwrap(), 0);
        assert!(
            !runtime.workers().is_reclaiming("never-existed"),
            "the sweep must clear a mark whose rows are gone"
        );

        runtime.close().await;
    }
}
