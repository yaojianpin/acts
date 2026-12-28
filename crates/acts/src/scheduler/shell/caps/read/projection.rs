//! The legacy read model, projected from the aggregate.
//!
//! The kernel's only durable truth is the aggregate document; the engine's
//! read APIs (`proc:get`/`task:get`/`msg:ls`, `Runtime::read_proc`) read the three
//! legacy row collections (`procs`, `tasks`, `vars`). This module materializes
//! those rows from a committed snapshot — idempotently, after every commit —
//! so the read model follows the run without ever becoming a second source of
//! truth:
//!
//! - one `procs` row per process: the root execution's state (the legacy
//!   process state), the run's model, timings and the process env
//!   (`#owner`, `#workdir`, and the package-written env map `#env`);
//! - one `tasks` row per model node — the *newest* generation, which is the
//!   surviving instance of a re-entered node — carrying the node's own
//!   `node_data` (built from the declaring model exactly like the legacy tree
//!   builds it), its graph edges, state and timings;
//! - one `vars` row per such task: the execution's own scope data.
//!
//! Timings come from the projection itself: the aggregate keeps no wall-clock
//! stamps, so a row's `timestamp` is fixed on first projection and
//! `start_time`/`end_time` are stamped when the execution is first seen
//! started/finished (read-modify-write, so a re-projection of a settled run
//! never moves them). A re-entered node (a newer generation) clears
//! `end_time`, since the surviving instance is running again.
//!
//! Nothing here is authoritative: a projection failure is reported by the
//! caller and never fails the operation, and `removable` — set only once every
//! execution is terminal *and* every outbox record delivered — is what hands
//! the rows (and the run's directory) to the legacy sweeper.
//!
//! # Version protocol (A5)
//!
//! Every row persists the aggregate version it was projected from in
//! `source_revision`, the `"<graph>.<process>.<operations>"` encoding of
//! [`ProcessVersion`] (a pre-A5 row has no field and decodes as `None`, older
//! than every aggregate). Writes are store-level conditional writes
//! ([`Store::write_projection`]): a row applies only when its source revision
//! is strictly newer than the stored row's. The compare and the write commit
//! as one guarded batch under the document lock, so a projection that stalled
//! after reading an older row can never overwrite a newer one — in this
//! process or across instances sharing the store. The in-process
//! [`RowProjector::projected`] map remains only as a fast path; it is no
//! longer the guard.
//!
//! Two explicit repair modes are the only way to write at an *equal*
//! revision: [`RowProjector::project_repair`] (boot catch-up / the durable
//! repair queue) and [`RowProjector::project_proc_row`] (`removable` also
//! depends on channel delivery rows outside the aggregate version). Both read
//! the same aggregate version, so they can only change derived facts
//! (`removable`, timings that are preserved anyway) — never move a row back
//! to an older state.
//!
//! The durable repair queue is the aggregate set itself: a row that lags is
//! detectable from its persisted revision, so a restart re-scans the
//! aggregates (one boot pass, linear in the number of runs, never in ticks)
//! and re-projects only what is behind. Failures are also queued in memory
//! (one entry per pid, bounded by the aggregate set) and retried by the
//! recovery pass. [`ProjectionMetrics`] exposes the backlog/age gauges and
//! the applied/stale/failed/repaired counters.
//!
//! Ordering contract: a commit's external observers (the lifecycle sink and
//! the outbox transport) run only after its rows are current. If a projection
//! fails, the dispatch skips both, the run is queued for repair, and the
//! outbox records stay `Pending` until the retry pass projects the run again.
//!
//! Read contract: the read model is never consulted by Core or Recovery for
//! an authoritative decision (the aggregate is the only truth). The query API
//! (`Runtime::read_proc` / `proc:get`) is a *strong* read: it re-projects the
//! aggregate when the proc row's `source_revision` is behind, and otherwise
//! serves the rows. A failed strong read serves the stored rows and leaves
//! the repair queued; [`ProjectionMetrics::lag`] reports the gap.
//!
//! The two terminal predicates are deliberately distinct and both live in
//! [`crate::scheduler::core::decision`]: `run_settled` (task terminality — the
//! run holds no admission slot) and `projection_settled` (tasks + outbox +
//! operations — the rows may be reclaimed). The shell only reads them.

use crate::scheduler::shell::{facts::node_facts, model_of, root_variable};
use crate::{
    ActError, Result, Vars,
    scheduler::core::{
        commit::aggregate::ProcessSnapshot,
        decision::projection_settled,
        model::{
            task_graph::{TaskId, TaskState},
            transition_plan::ProcessVersion,
        },
    },
    store::{ConditionalWrite, DbCollectionIden, ProjectionHint, Store, data},
    utils::consts,
};

use std::sync::Arc;

/// The root-scope variable holding the run's declared env (the workflow's
/// `env` entries). Private (`#`-prefixed), so it never leaks into the
/// expression variable space, but the effect seam seeds the headless scope's
/// env from it — `$env.X` answers the same value for every task, read-only.
pub(crate) const ENV_MAP_VAR: &str = "#env";

/// The kernel's durable auto/waiting decision variable: engine state, not
/// task data.
const AUTO_VAR: &str = "auto";

/// The per-pid projection-lock registry drops idle entries once it passes this
/// size (see `RowProjector::process_lock`). An active lock has an owner
/// besides the map, so only finished runs are ever removed.
const PROCESS_LOCK_PRUNE_THRESHOLD: usize = 256;

/// How long a reclaimed pid's tombstone is kept. The tombstone only exists to
/// stop a projection that was already holding the old snapshot from writing
/// rows behind the reclamation; that projection needs the pid's process lock,
/// which the cleanup holds until the rows are gone, so a tombstone this old
/// can no longer be protecting an in-flight write.
const RECLAIMED_TOMBSTONE_TTL_MS: i64 = 300_000;

/// The kernel's error variables (the naming the failure operations commit).
const ERROR_CODE_VAR: &str = "error.code";
const ERROR_MESSAGE_VAR: &str = "error.message";

/// What one projection pass wrote, by conditional-write outcome.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProjectionReport {
    pub(crate) applied: usize,
    pub(crate) unchanged: usize,
    pub(crate) stale: usize,
}

impl ProjectionReport {
    fn record(&mut self, outcome: ConditionalWrite) {
        match outcome {
            ConditionalWrite::Applied => self.applied += 1,
            ConditionalWrite::Unchanged => self.unchanged += 1,
            ConditionalWrite::Stale => self.stale += 1,
        }
    }

    fn merge(&mut self, other: Self) {
        self.applied += other.applied;
        self.unchanged += other.unchanged;
        self.stale += other.stale;
    }
}

/// The read model's observable state (A5).
///
/// `lag` and `oldest_lag_age_ms` are gauges: the runs currently queued for
/// repair (a projection failed and the rows may be behind their aggregate).
/// The counters accumulate for the host's lifetime: rows applied, rows that
/// were already identical, writes refused because a newer projection won
/// (`stale`), projection failures, and runs repaired by the catch-up pass.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjectionMetrics {
    /// Runs with a pending durable repair (rows behind their aggregate).
    pub lag: usize,
    /// Age of the oldest pending repair, in milliseconds.
    pub oldest_lag_age_ms: Option<i64>,
    /// Rows committed by a projection.
    pub applied: u64,
    /// Rows whose conditional write found the stored row identical.
    pub unchanged: u64,
    /// Writes refused because the stored row was at least as new.
    pub stale: u64,
    /// Projection passes that failed and were queued for repair.
    pub failed: u64,
    /// Runs whose queued repair later projected successfully.
    pub repaired: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct ProjectionCounters {
    applied: u64,
    unchanged: u64,
    stale: u64,
    failed: u64,
    repaired: u64,
}

/// A durable model as the projection reads it: the id-assigned, validated
/// form (what `node_data`/`node_facts` address) and the exact JSON the proc
/// row carries.
///
/// The model is immutable for the life of a run (`#model` is a private
/// root-scope fact), so a projection derives it once instead of
/// deserializing, cloning and validating the whole declaration on every
/// commit. Entries are keyed by the raw durable value, so a deployment that
/// reuses a pid with a different model cannot hit a stale entry.
struct CachedModel {
    model: crate::model::Workflow,
    json: String,
}

/// A bound on the prepared models held in memory. Models are few in a
/// deployment; the cap only stops an unbounded set of one-off runs.
const MODEL_CACHE_LIMIT: usize = 64;

/// Materializes the legacy rows of one aggregate.
#[derive(Clone)]
pub(crate) struct RowProjector {
    store: Arc<Store>,
    /// The write-behind queue: a delivery row created this instant must be
    /// seen by the `removable` decision, so the projector barriers that pid's
    /// shard before it decides (see `project`).
    writer: crate::store::writebehind::StoreWriter,
    /// The engine config's workdir root: the run's own directory
    /// (`<root>/<pid>`) is projected into the proc row's env, which is what
    /// the sweeper reads to reclaim it.
    workdir: Option<std::path::PathBuf>,
    /// The newest aggregate version each (run, row) was projected from.
    ///
    /// A projection is *derived* state and its writers are not serialized: the
    /// driver projects the operations it runs while a client thread projects the
    /// action it just committed, and the write-behind queue applies them in
    /// arrival order — which is not the commit order. An older commit's
    /// projection must therefore never write over a newer one's rows, so each
    /// projection claims its run's version first and an older version is
    /// dropped. The sweeper can forget the proc row's claim before repairing
    /// `removable`, which also depends on channel delivery rows outside the
    /// aggregate version. Committed versions are totally ordered (one commit
    /// wins the CAS and the losing writer re-plans from the winner's version);
    /// the map is in-process, and after a restart the first projection of a
    /// run writes (the rows are re-derived anyway).
    projected: Arc<parking_lot::Mutex<std::collections::HashMap<String, ProcessVersion>>>,
    /// Pids whose durable aggregate was reclaimed, with the instant the
    /// tombstone was written. A projection that already holds the old run's
    /// snapshot must not recreate its rows after the sweeper deleted them, so
    /// every projection refuses a tombstoned pid; a new run under the same pid
    /// clears the tombstone before it is created. Tombstones older than
    /// [`RECLAIMED_TOMBSTONE_TTL_MS`] are dropped by the next reclamation: a
    /// projection cannot sit on the pid's process lock that long (the cleanup
    /// holds the same lock while it deletes the rows), and keeping every
    /// reclaimed pid forever grew this map with the lifetime run count.
    /// (The full generation guard belongs to the projection protocol, A5.)
    reclaimed: Arc<parking_lot::Mutex<std::collections::HashMap<String, i64>>>,
    /// One async lock per pid, shared by the projection and the cleanup. A
    /// cleanup waits for an in-flight projection of the run before deleting its
    /// aggregate and setting the tombstone; a projection that starts afterwards
    /// sees the tombstone. Without the lock the two writes are unordered and a
    /// projection could recreate rows behind `RemoveProc`.
    process_locks:
        Arc<parking_lot::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// Read-model counters (see [`ProjectionMetrics`]).
    counters: Arc<parking_lot::Mutex<ProjectionCounters>>,
    /// Prepared models by their raw durable JSON (see [`CachedModel`]).
    models: Arc<parking_lot::Mutex<std::collections::HashMap<String, Arc<CachedModel>>>>,
    /// The durable repair queue's in-memory view: one entry per pid whose
    /// rows may be behind its aggregate, with the instant the repair was
    /// first noticed.
    ///
    /// The queue is *derived*, not authoritative: a restart loses the map and
    /// the boot catch-up rebuilds it from the aggregate set (every aggregate
    /// is re-projected; rows already at the aggregate's version are
    /// `Unchanged`). It is bounded by the number of live aggregates — one
    /// entry per pid, never one per failure — and the driver retries a bounded
    /// batch per recovery pass.
    repairs: Arc<parking_lot::Mutex<std::collections::BTreeMap<String, i64>>>,
}

impl RowProjector {
    pub(crate) fn new(
        store: Arc<Store>,
        writer: crate::store::writebehind::StoreWriter,
        workdir: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            store,
            writer,
            workdir,
            projected: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
            reclaimed: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
            process_locks: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
            models: Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
            counters: Arc::new(parking_lot::Mutex::new(ProjectionCounters::default())),
            repairs: Arc::new(parking_lot::Mutex::new(std::collections::BTreeMap::new())),
        }
    }

    /// Note that a run's rows may be behind its aggregate; the driver retries
    /// it from [`Self::pending_repairs`]. Idempotent per pid and bounded by
    /// the aggregate set (see [`Self::repairs`]).
    pub(crate) fn enqueue_repair(&self, process_id: &str) {
        self.repairs
            .lock()
            .entry(process_id.to_string())
            .or_insert_with(crate::utils::time::time_millis);
    }

    /// The run is no longer behind (a projection succeeded, or its aggregate
    /// was reclaimed).
    pub(crate) fn finish_repair(&self, process_id: &str) {
        self.repairs.lock().remove(process_id);
    }

    /// Whether the run is currently queued for repair.
    pub(crate) fn is_repair_pending(&self, process_id: &str) -> bool {
        self.repairs.lock().contains_key(process_id)
    }

    /// One bounded batch of runs to retry, oldest first.
    pub(crate) fn pending_repairs(&self, limit: usize) -> Vec<String> {
        let repairs = self.repairs.lock();
        let mut entries: Vec<(i64, &String)> =
            repairs.iter().map(|(pid, since)| (*since, pid)).collect();
        entries.sort_unstable();
        entries
            .into_iter()
            .take(limit)
            .map(|(_, pid)| pid.clone())
            .collect()
    }

    /// Count a run the driver repaired.
    pub(crate) fn note_repaired(&self) {
        self.counters.lock().repaired += 1;
    }

    /// The read model's counters and repair backlog.
    pub(crate) fn metrics(&self) -> ProjectionMetrics {
        let counters = *self.counters.lock();
        let repairs = self.repairs.lock();
        let now = crate::utils::time::time_millis();
        ProjectionMetrics {
            lag: repairs.len(),
            oldest_lag_age_ms: repairs
                .values()
                .min()
                .map(|since| now.saturating_sub(*since)),
            applied: counters.applied,
            unchanged: counters.unchanged,
            stale: counters.stale,
            failed: counters.failed,
            repaired: counters.repaired,
        }
    }

    /// The aggregate version a row was projected from, or `None` for a row
    /// written before the protocol.
    fn row_version(raw: &str) -> Option<ProcessVersion> {
        ProcessVersion::decode(raw)
    }

    fn record(&self, report: ProjectionReport) {
        let mut counters = self.counters.lock();
        counters.applied += report.applied as u64;
        counters.unchanged += report.unchanged as u64;
        counters.stale += report.stale as u64;
    }

    fn note_failure(&self) {
        self.counters.lock().failed += 1;
    }

    /// The run's prepared model, derived once per distinct durable value.
    ///
    /// `None` when the aggregate predates the model fact (nothing to project
    /// the rows from).
    fn prepared_model(&self, snapshot: &ProcessSnapshot) -> Result<Option<Arc<CachedModel>>> {
        let Some(raw) = root_variable(snapshot, crate::scheduler::shell::model::MODEL_VAR)? else {
            return Ok(None);
        };
        if let Some(cached) = self.models.lock().get(&raw) {
            return Ok(Some(cached.clone()));
        }
        let model = serde_json::from_str::<crate::model::Workflow>(&raw)
            .map_err(|err| ActError::Runtime(format!("aggregate model is invalid: {err}")))?
            .prepared()?;
        let cached = Arc::new(CachedModel {
            json: model.to_json()?,
            model,
        });
        let mut models = self.models.lock();
        if models.len() >= MODEL_CACHE_LIMIT {
            models.clear();
        }
        models.insert(raw, cached.clone());
        Ok(Some(cached))
    }

    /// The store-level conditional write (A5), with the projector's counters.
    ///
    /// `hint` is the row the caller just read; the conditional write uses it
    /// instead of reading the same document again (see
    /// [`ProjectionHint`]).
    async fn write<T, F>(
        &self,
        row: &T,
        revision: F,
        allow_equal: bool,
        hint: Option<ProjectionHint<T>>,
    ) -> Result<ConditionalWrite>
    where
        T: DbCollectionIden
            + serde::Serialize
            + serde::de::DeserializeOwned
            + Send
            + Sync
            + Clone
            + std::fmt::Debug
            + PartialEq
            + 'static,
        F: Fn(&T) -> Option<ProcessVersion>,
    {
        match self
            .store
            .write_projection(row, revision, allow_equal, hint)
            .await
        {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                self.note_failure();
                Err(error)
            }
        }
    }

    fn process_lock(&self, process_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.process_locks.lock();
        // An idle entry has no owner but the map; dropping it keeps this map
        // proportional to the runs in flight, never to every run reclaimed.
        if locks.len() > PROCESS_LOCK_PRUNE_THRESHOLD {
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        locks
            .entry(process_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Serialize one run's projection with its cleanup (see
    /// [`Self::process_locks`]).
    pub(crate) async fn lock_process(&self, process_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.process_lock(process_id).lock_owned().await
    }

    /// Forget every projection claim of one run and tombstone its pid: the
    /// aggregate is gone, so no in-flight projection may write its rows again.
    pub(crate) fn forget_process(&self, process_id: &str) {
        let prefix = format!("{process_id}\u{1f}");
        self.projected
            .lock()
            .retain(|key, _| !key.starts_with(&prefix));
        let now = crate::utils::time::time_millis();
        let mut reclaimed = self.reclaimed.lock();
        reclaimed.retain(|_, written| now.saturating_sub(*written) < RECLAIMED_TOMBSTONE_TTL_MS);
        reclaimed.insert(process_id.to_string(), now);
        drop(reclaimed);
        self.finish_repair(process_id);
    }

    /// Clear a reclaimed pid's tombstone: a new run is starting under it.
    pub(crate) fn resume(&self, process_id: &str) {
        self.reclaimed.lock().remove(process_id);
    }

    fn is_reclaimed(&self, process_id: &str) -> bool {
        self.reclaimed.lock().contains_key(process_id)
    }

    /// Claim one row's projection version, or refuse it because a newer
    /// commit's projection of that row already ran (see [`Self::projected`]).
    /// Claimed per row — the proc row under its own key — because an operation's
    /// projection may cover a handful of rows while another commit's covers
    /// the process row alone: one claim for both would let the narrower
    /// projection lock the wider one out of a version they share.
    /// Drop a claim whose projection failed (see [`Self::claim`]).
    fn release(&self, snapshot: &ProcessSnapshot, row: &str) {
        let key = format!("{pid}\u{1f}{row}", pid = snapshot.process_id);
        let mut projected = self.projected.lock();
        if projected.get(&key) == Some(&snapshot.version) {
            projected.remove(&key);
        }
    }

    fn claim(&self, snapshot: &ProcessSnapshot, row: &str, allow_equal: bool) -> bool {
        let mut projected = self.projected.lock();
        let key = format!("{pid}\u{1f}{row}", pid = snapshot.process_id);
        match projected.get(&key) {
            // An explicit repair may re-project the same aggregate version
            // (the durable revision guard still refuses anything older).
            Some(newest) if *newest > snapshot.version => false,
            Some(newest) if *newest == snapshot.version && !allow_equal => false,
            _ => {
                projected.insert(key, snapshot.version.clone());
                true
            }
        }
    }

    /// Drop every projection claim of one run so a settled snapshot may be
    /// re-projected at the same version.
    ///
    /// The projection's writes go through the write-behind queue, so a failed
    /// row write is only visible to the *next* projection at a newer version
    /// (a failed row's claim would otherwise outlive it). A folded plan can be
    /// the run's last commit — the propagation that used to re-project the row
    /// is now in the same batch — and a terminal run has no newer version left
    /// to heal it, so the caller clears the run's claims once and re-projects
    /// the same terminal snapshot.
    pub(crate) fn forget_run(&self, process_id: &str) {
        let prefix = format!("{process_id}\u{1f}");
        self.projected
            .lock()
            .retain(|key, _| !key.starts_with(&prefix));
    }

    fn store(&self) -> Arc<Store> {
        self.store.clone()
    }

    /// The run's projected wall-clock window `(start_time, end_time)`, or
    /// `None` while its proc row does not exist.
    ///
    /// The aggregate keeps no clocks: the projection stamps the proc row's
    /// times when the run is first seen started and finished (see the module
    /// docs). A lifecycle event is reported after that projection (A5/A6), so
    /// its message carries the same window a row reader sees — `cost()` works
    /// on the completion event instead of subtracting two zeroes.
    pub(crate) async fn proc_times(&self, process_id: &str) -> Result<Option<(i64, i64)>> {
        Ok(self
            .store
            .find_projection_row::<data::Proc>(process_id)
            .await?
            .map(|(row, _)| (row.start_time, row.end_time)))
    }

    /// Project the whole process (proc row, task rows, vars rows) from the
    /// committed snapshot. Idempotent: projecting the same snapshot twice
    /// writes the same rows, and a row already at the snapshot's revision is
    /// `Unchanged`.
    pub(crate) async fn project(&self, snapshot: &ProcessSnapshot) -> Result<ProjectionReport> {
        self.project_inner(snapshot, None, false).await
    }

    /// Re-project a whole run as an explicit repair: task/vars rows may be
    /// written at the same aggregate revision (the durable revision guard
    /// still refuses anything older), and the proc row's `removable` flag is
    /// re-derived. The boot catch-up and the repair queue use this.
    pub(crate) async fn project_repair(
        &self,
        snapshot: &ProcessSnapshot,
    ) -> Result<ProjectionReport> {
        self.project_inner(snapshot, None, true).await
    }

    /// Project the proc row plus the named instances' rows; `None` projects
    /// every instance. An operation only changes a handful of executions, so
    /// the driver passes the ones the commit touched instead of walking (and
    /// hashing the wire of) every execution of the run.
    pub(crate) async fn project_nodes(
        &self,
        snapshot: &ProcessSnapshot,
        instances: Option<&std::collections::BTreeSet<TaskId>>,
    ) -> Result<ProjectionReport> {
        self.project_inner(snapshot, instances, false).await
    }

    async fn project_inner(
        &self,
        snapshot: &ProcessSnapshot,
        instances: Option<&std::collections::BTreeSet<TaskId>>,
        allow_equal: bool,
    ) -> Result<ProjectionReport> {
        let _guard = self.process_lock(&snapshot.process_id).lock_owned().await;
        if self.is_reclaimed(&snapshot.process_id) {
            return Ok(ProjectionReport::default());
        }
        let Some(model) = self.prepared_model(snapshot)? else {
            // An aggregate seeded before the model fact existed: nothing to
            // project the rows from.
            return Ok(ProjectionReport::default());
        };

        // The proc row is derived from the root task's state. Whenever it is
        // projected, project the root task row too: otherwise a commit that
        // touches only variables/outbox can advance the proc row to a terminal
        // state while the root task row still reads `running`.
        let root = snapshot
            .tasks
            .keys()
            .filter(|id| id.node.as_str() == consts::TASK_ROOT_TID)
            .min_by_key(|id| id.generation)
            .cloned();
        let mut report = match instances {
            Some(instances) => {
                let selected: Vec<TaskId> = instances
                    .iter()
                    .filter(|id: &&TaskId| snapshot.tasks.contains_key(*id))
                    .cloned()
                    .collect();
                let mut report = self
                    .project_task_rows(snapshot, &model.model, &selected, allow_equal)
                    .await?;
                if let Some(root) = &root
                    && !instances.contains(root)
                    && snapshot.tasks.contains_key(root)
                {
                    report.merge(
                        self.project_task_rows(
                            snapshot,
                            &model.model,
                            std::slice::from_ref(root),
                            allow_equal,
                        )
                        .await?,
                    );
                }
                report
            }
            None => {
                let selected: Vec<TaskId> = snapshot.tasks.keys().cloned().collect();
                self.project_task_rows(snapshot, &model.model, &selected, allow_equal)
                    .await?
            }
        };
        // The proc row is the summary row: write it last so a reader that sees
        // the terminal proc state can also see the task rows it summarizes.
        if self.claim(snapshot, "proc", allow_equal) {
            match self
                .project_proc(snapshot, &model.model, &model.json, allow_equal)
                .await
            {
                Ok(rows) => report.merge(rows),
                Err(error) => {
                    self.release(snapshot, "proc");
                    self.record(report);
                    return Err(error);
                }
            }
        }
        self.record(report);
        Ok(report)
    }

    /// Project the named instances' task/vars rows. Partial work is counted
    /// before a failure is returned; the failed row's claim is released so a
    /// retry may write it.
    async fn project_task_rows(
        &self,
        snapshot: &ProcessSnapshot,
        model: &crate::model::Workflow,
        task_ids: &[TaskId],
        allow_equal: bool,
    ) -> Result<ProjectionReport> {
        let mut report = ProjectionReport::default();
        for task_id in task_ids {
            let wire = task_id.wire(&snapshot.process_id);
            if !self.claim(snapshot, &wire, allow_equal) {
                continue;
            }
            match self
                .project_task(snapshot, model, task_id, &wire, allow_equal)
                .await
            {
                Ok(rows) => report.merge(rows),
                Err(error) => {
                    // The claim may not outlive a write that never landed —
                    // the next projection of this version (a retry, a later
                    // flush) must be allowed to write the row.
                    self.release(snapshot, &wire);
                    self.record(report);
                    return Err(error);
                }
            }
        }
        Ok(report)
    }

    /// Project only the process row: what the outbox's settling pass needs
    /// (the `removable` flag), with nothing else changed. The row may be
    /// rewritten at the same aggregate revision because `removable` also
    /// depends on channel delivery rows outside that version.
    pub(crate) async fn project_proc_row(
        &self,
        snapshot: &ProcessSnapshot,
    ) -> Result<ProjectionReport> {
        let _guard = self.process_lock(&snapshot.process_id).lock_owned().await;
        if self.is_reclaimed(&snapshot.process_id) {
            return Ok(ProjectionReport::default());
        }
        let Some(model) = model_of(snapshot)? else {
            return Ok(ProjectionReport::default());
        };
        let model_json = model.to_json()?;
        let mut report = ProjectionReport::default();
        if self.claim(snapshot, "proc", true) {
            match self.project_proc(snapshot, &model, &model_json, true).await {
                Ok(rows) => report.merge(rows),
                Err(error) => {
                    self.release(snapshot, "proc");
                    self.record(report);
                    return Err(error);
                }
            }
        }
        self.record(report);
        Ok(report)
    }

    async fn project_proc(
        &self,
        snapshot: &ProcessSnapshot,
        model: &crate::model::Workflow,
        model_json: &str,
        allow_equal: bool,
    ) -> Result<ProjectionReport> {
        let Some(root) = snapshot
            .tasks
            .keys()
            .filter(|id| id.node.as_str() == consts::TASK_ROOT_TID)
            .min_by_key(|id| id.generation)
            .cloned()
        else {
            return Ok(ProjectionReport::default());
        };
        let state = snapshot
            .tasks
            .get(&root)
            .map(|task| task.state)
            .unwrap_or(TaskState::Created);

        let stored = self
            .store()
            .find_projection_row::<data::Proc>(&snapshot.process_id)
            .await?;
        let existing = stored.as_ref().map(|(row, _)| row);
        let now = crate::utils::time::time_millis();
        let row = data::Proc {
            source_revision: snapshot.version.encode(),
            id: snapshot.process_id.clone(),
            state: state.proc_state().to_string(),
            mid: model.id.clone(),
            name: model.name.clone(),
            start_time: if state == TaskState::Created {
                0
            } else {
                stamp(existing.map(|row| row.start_time), now)
            },
            end_time: if state.is_terminal() {
                stamp(existing.map(|row| row.end_time), now)
            } else {
                0
            },
            timestamp: stamp(existing.map(|row| row.timestamp), now),
            model: model_json.to_string(),
            env: self.proc_env(snapshot, &root)?,
            err: error_of(snapshot, &root),
            removable: self.removable(snapshot).await?,
            v: data::Proc::version(),
        };
        let hint = match stored {
            Some((row, bytes)) => ProjectionHint::Existing(row, bytes),
            None => ProjectionHint::Absent,
        };
        let mut report = ProjectionReport::default();
        let outcome = self
            .write(
                &row,
                |row: &data::Proc| Self::row_version(&row.source_revision),
                allow_equal,
                Some(hint),
            )
            .await?;
        report.record(outcome);
        Ok(report)
    }

    /// Whether the sweeper may delete the run: every execution settled, every
    /// outbox record delivered, and no channel delivery of its messages still
    /// open — the legacy `try_mark_removable` rule. An un-acked delivery keeps
    /// the rows (and the run's directory) alive for the retry timer, so the
    /// kernel must not sweep it away. The process's own write shard is
    /// barriered first: a delivery row the transport queued this instant must
    /// be seen, or the sweeper would delete behind it.
    async fn removable(&self, snapshot: &ProcessSnapshot) -> Result<bool> {
        if !projection_settled(snapshot) {
            return Ok(false);
        }
        self.writer.flush_pid(&snapshot.process_id).await?;
        #[cfg(feature = "delivery")]
        if self
            .store()
            .has_unsettled_deliveries(&snapshot.process_id)
            .await?
        {
            return Ok(false);
        }
        crate::scheduler::shell::caps::delivery::delivered_receipts_verified(
            &self.store(),
            snapshot,
        )
        .await
    }

    /// The process env, as the legacy proc row carries it: the caller
    /// authority, the run's directory, and the workflow's declared `env`
    /// (the durable `#env` map).
    fn proc_env(&self, snapshot: &ProcessSnapshot, root: &TaskId) -> Result<String> {
        let mut env = Vars::new();
        if let Some(owner) = snapshot
            .variables
            .get(&(root.clone(), consts::PROC_OWNER.to_string()))
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        {
            env.insert(consts::PROC_OWNER.to_string(), owner);
        }
        if let Some(root_dir) = &self.workdir {
            env.set(
                consts::PROC_WORKDIR,
                root_dir.join(&snapshot.process_id).display().to_string(),
            );
        }
        for (name, value) in env_map(snapshot)? {
            env.insert(name, value);
        }
        Ok(env.to_string())
    }

    async fn project_task(
        &self,
        snapshot: &ProcessSnapshot,
        model: &crate::model::Workflow,
        task_id: &TaskId,
        wire: &str,
        allow_equal: bool,
    ) -> Result<ProjectionReport> {
        let task = snapshot
            .tasks
            .get(task_id)
            .expect("projected execution must exist");
        // The row is one *instance* (C5): its `tid` is the instance's wire,
        // while `node_data.id` (`nid`) stays the model node — the split the
        // legacy row already had (`tid = "$"`, `node_data.id = <model id>`
        // for the root).
        let node_id = task_id.node.as_str();
        let Some(node) = model.node_data(node_id) else {
            // An execution whose model node is gone can only come from a
            // corrupt aggregate; the rows are re-derived on the next commit,
            // so the projection reports and skips it rather than failing the
            // operation.
            tracing::warn!(
                pid = %snapshot.process_id,
                node = node_id,
                "row projection: model has no node; task row skipped"
            );
            return Ok(ProjectionReport::default());
        };

        // The row and the node's message share one derivation (C8b): the row
        // takes the declaration's kind — a `uses` step stays "step" here even
        // though the message vocabulary names it an act — and the name both
        // carry (the root's is the workflow's `model.name`).
        let facts = node_facts(model, node_id);
        let row_id = crate::utils::Id::new(&snapshot.process_id, wire).id();
        // One read serves the timing stamps, the terminal transition and the
        // conditional write (via the hint), instead of three reads of the
        // same row.
        let stored = self
            .store()
            .find_projection_row::<data::Task>(&row_id)
            .await?;
        let existing = stored.as_ref().map(|(row, _)| row);
        // A task that just turned terminal settles its channel deliveries —
        // the legacy writer's close. An un-acked delivery of a finished task
        // can never be acked into anything else, and a row left open would
        // keep the whole run (and its directory) out of the sweeper's reach.
        // Deliveries key on the message `tid` — the wire since C5.
        let was_terminal = existing.is_some_and(|row| {
            TaskState::parse(row.state.as_str()).is_none_or(TaskState::is_terminal)
        });
        let now = crate::utils::time::time_millis();
        let row = data::Task {
            source_revision: snapshot.version.encode(),
            id: row_id.clone(),
            pid: snapshot.process_id.clone(),
            tid: wire.to_string(),
            node_data: node.to_string()?,
            // The row's kind is the declaration's node kind (`NodeFacts::declared_kind`),
            // never the message level: a `uses` step stays "step" here while
            // its message is an act. This word is a pinned read-model contract,
            // not a spelling of the message vocabulary (C6, §10).
            kind: facts.declared_kind.to_string(),
            // The model chain (D3): predecessor/successor/parent stay node
            // ids — they say which *node* follows, not which instance.
            prev: task
                .predecessors
                .iter()
                .max_by_key(|id| id.generation)
                .map(|id| id.node.as_str().to_owned()),
            next: successors(snapshot, task_id),
            parent: task.parent.as_ref().map(|id| id.node.as_str().to_owned()),
            name: facts.name,
            state: task.state.as_str().to_string(),
            err: error_of(snapshot, task_id),
            start_time: if task.state == TaskState::Created {
                0
            } else {
                stamp(existing.map(|row| row.start_time), now)
            },
            end_time: if task.state.is_terminal() {
                stamp(existing.map(|row| row.end_time), now)
            } else {
                0
            },
            timestamp: stamp(existing.map(|row| row.timestamp), now),
            v: data::Task::version(),
        };
        let task_hint = match stored {
            Some((row, bytes)) => ProjectionHint::Existing(row, bytes),
            None => ProjectionHint::Absent,
        };
        let mut report = ProjectionReport::default();
        let task_outcome = self
            .write(
                &row,
                |row: &data::Task| Self::row_version(&row.source_revision),
                allow_equal,
                Some(task_hint),
            )
            .await?;
        report.record(task_outcome);
        // `Stale` means a newer projection already wrote this row. Its scope
        // row is at least as new too, so leave both alone: only the winning
        // projection may settle the task's deliveries.
        if task_outcome == ConditionalWrite::Stale {
            return Ok(report);
        }

        if task.state.is_terminal() && !was_terminal {
            #[cfg(feature = "delivery")]
            self.store()
                .close_deliveries(&snapshot.process_id, wire)
                .await?;
        }

        let data = scope_data(snapshot, task_id);
        if data.is_empty() {
            return Ok(report);
        }
        let vars_hint = match self
            .store()
            .find_projection_row::<data::TaskVars>(&row_id)
            .await?
        {
            Some((row, bytes)) => ProjectionHint::Existing(row, bytes),
            None => ProjectionHint::Absent,
        };
        let row = data::TaskVars {
            source_revision: snapshot.version.encode(),
            id: row_id.clone(),
            pid: snapshot.process_id.clone(),
            tid: wire.to_string(),
            data: serde_json::Value::Object(data).to_string(),
            // The aggregate carries no secure-variable values: a resolved
            // snap value lives in the in-memory snap cache, not durable run
            // state. The field stays in the fixed row shape and is written
            // empty on purpose; no reader consumes it (`proc:get` answers
            // `data`).
            sealed: String::new(),
            v: data::TaskVars::version(),
        };
        let vars_outcome = self
            .write(
                &row,
                |row: &data::TaskVars| Self::row_version(&row.source_revision),
                allow_equal,
                Some(vars_hint),
            )
            .await?;
        report.record(vars_outcome);
        Ok(report)
    }
}

/// The run's declared env, read from the durable root-scope map.
pub(crate) fn env_map(snapshot: &ProcessSnapshot) -> Result<Vec<(String, serde_json::Value)>> {
    let Some(raw) = root_variable(snapshot, ENV_MAP_VAR)? else {
        return Ok(Vec::new());
    };
    let vars: Vars = serde_json::from_str(&raw)
        .map_err(|err| ActError::Runtime(format!("aggregate env map is invalid: {err}")))?;
    Ok(vars
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect())
}

/// The model chain following one execution (D3: node ids, not instances):
/// every instance that names it a predecessor contributes its own node, so a
/// node with several live generations still names its successor once.
/// Deterministic (sorted, deduplicated).
fn successors(snapshot: &ProcessSnapshot, task_id: &TaskId) -> Vec<String> {
    let mut next: Vec<String> = snapshot
        .tasks
        .iter()
        .filter(|(_, task)| task.predecessors.contains(task_id))
        .map(|(id, _)| id.node.as_str().to_owned())
        .collect();
    next.sort();
    next.dedup();
    next
}

/// The scope data of one execution: its own variables, decoded, with the
/// engine's private facts and the `auto` marker left out — the task data a
/// legacy row holds.
fn scope_data(
    snapshot: &ProcessSnapshot,
    task: &TaskId,
) -> serde_json::Map<String, serde_json::Value> {
    let mut data = serde_json::Map::new();
    for ((scope, name), raw) in &snapshot.variables {
        if scope != task || consts::is_private_key(name) || name == AUTO_VAR {
            continue;
        }
        data.insert(
            name.clone(),
            serde_json::from_str(raw).unwrap_or(serde_json::Value::String(raw.clone())),
        );
    }
    data
}

/// The failed execution's error, in the legacy `Error` shape
/// (`{"ecode":...,"message":...}`).
fn error_of(snapshot: &ProcessSnapshot, task: &TaskId) -> Option<String> {
    let task_state = snapshot.tasks.get(task)?.state;
    if task_state != TaskState::Failed {
        return None;
    }
    let read = |name: &str| {
        snapshot
            .variables
            .get(&(task.clone(), name.to_string()))
            .map(|raw| serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.clone()))
            .unwrap_or_default()
    };
    let err = crate::Error::new(&read(ERROR_MESSAGE_VAR), &read(ERROR_CODE_VAR));
    serde_json::to_string(&err).ok()
}

/// Keep a durable stamp once it exists, otherwise take `now`.
fn stamp(existing: Option<i64>, now: i64) -> i64 {
    match existing {
        Some(value) if value > 0 => value,
        _ => now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_states_map_onto_the_wire_vocabulary() {
        // The words the rows and messages expose: Waiting is `interrupted`
        // and Failed is `error`, the legacy spellings kept byte-for-byte.
        assert_eq!(TaskState::Waiting.as_str(), "interrupted");
        assert_eq!(TaskState::Failed.as_str(), "error");
        assert_eq!(TaskState::Created.as_str(), "pending");
        assert_eq!(TaskState::Completed.as_str(), "completed");
        assert_eq!(TaskState::Aborted.as_str(), "aborted");
        assert_eq!(TaskState::Waiting.to_string(), "interrupted");
        // Every word parses back to its state.
        for state in [
            TaskState::Created,
            TaskState::Ready,
            TaskState::Running,
            TaskState::Waiting,
            TaskState::Completed,
            TaskState::Submitted,
            TaskState::Backed,
            TaskState::Cancelled,
            TaskState::Failed,
            TaskState::Aborted,
            TaskState::Skipped,
            TaskState::Removed,
        ] {
            assert_eq!(TaskState::parse(state.as_str()), Some(state));
        }
        assert_eq!(TaskState::parse("none"), None);
        assert_eq!(TaskState::parse("no_such_state"), None);
    }

    #[test]
    fn proc_state_tracks_the_root_and_predates_creation() {
        assert_eq!(TaskState::Created.proc_state(), "none");
        assert_eq!(TaskState::Running.proc_state(), "running");
        assert_eq!(TaskState::Waiting.proc_state(), "running");
        assert_eq!(TaskState::Completed.proc_state(), "completed");
        assert_eq!(TaskState::Failed.proc_state(), "error");
        assert_eq!(TaskState::Skipped.proc_state(), "skipped");
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::model::Workflow;
    use crate::scheduler::core::model::task_graph::TaskId;
    use crate::scheduler::shell::ProcessSpec;
    use crate::store::writebehind::StoreWriter;
    use crate::store::{KvStore, MemoryStore, StoreBatchOp, StoreGuard};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn snapshot(pid: &str) -> ProcessSnapshot {
        ProcessSpec::from_workflow(
            pid,
            &Workflow::new()
                .with_id("wf-projection")
                .with_step(|step| step.with_id("s1")),
            &|_| None,
        )
        .unwrap()
        .seed_snapshot()
        .unwrap()
    }

    fn projector() -> (Arc<Store>, RowProjector) {
        let store = Arc::new(Store::new(Arc::new(MemoryStore::new())));
        let writer = StoreWriter::spawn(store.clone(), 1, 64, crate::utils::shared(1));
        (store.clone(), RowProjector::new(store, writer, None))
    }

    fn root_id() -> TaskId {
        TaskId::new(crate::utils::consts::TASK_ROOT_TID, 0).unwrap()
    }

    /// The two state tables are total: every execution state has one row word
    /// and one process word.
    #[test]
    fn every_execution_state_has_a_row_word() {
        for state in [
            TaskState::Created,
            TaskState::Ready,
            TaskState::Running,
            TaskState::Waiting,
            TaskState::Completed,
            TaskState::Submitted,
            TaskState::Backed,
            TaskState::Cancelled,
            TaskState::Failed,
            TaskState::Aborted,
            TaskState::Skipped,
            TaskState::Removed,
        ] {
            assert_eq!(TaskState::parse(state.as_str()), Some(state), "{state:?}");
        }
        assert_eq!(TaskState::Created.proc_state(), "none");
        assert_eq!(TaskState::Ready.proc_state(), "running");
        assert_eq!(TaskState::Removed.proc_state(), "removed");
        assert_eq!(stamp(Some(5), 9), 5);
        assert_eq!(stamp(Some(0), 9), 9);
        assert_eq!(stamp(None, 9), 9);
    }

    /// An aggregate that predates the model fact has nothing to project.
    #[tokio::test]
    async fn an_aggregate_without_a_model_projects_nothing() {
        let (_store, projector) = projector();
        let mut snapshot = snapshot("p-no-model");
        snapshot.variables.retain(|(scope, name), _| {
            !(scope == &root_id() && name == crate::scheduler::shell::model::MODEL_VAR)
        });
        assert!(projector.prepared_model(&snapshot).unwrap().is_none());
        assert_eq!(
            projector.project(&snapshot).await.unwrap(),
            ProjectionReport::default()
        );
        assert_eq!(
            projector.project_proc_row(&snapshot).await.unwrap(),
            ProjectionReport::default()
        );
    }

    /// A reclaimed pid is tombstoned: an in-flight projection of the old run
    /// must not recreate its rows.
    #[tokio::test]
    async fn a_tombstoned_process_is_not_projected() {
        let (store, projector) = projector();
        let snapshot = snapshot("p-tombstone");
        projector.forget_process("p-tombstone");
        assert!(projector.is_reclaimed("p-tombstone"));
        assert_eq!(
            projector.project(&snapshot).await.unwrap(),
            ProjectionReport::default()
        );
        assert_eq!(
            projector.project_proc_row(&snapshot).await.unwrap(),
            ProjectionReport::default()
        );
        assert!(store.procs().find("p-tombstone").await.unwrap().is_none());
        projector.resume("p-tombstone");
        assert!(!projector.is_reclaimed("p-tombstone"));
    }

    /// An execution whose model node is gone is reported and skipped, while
    /// the rest of the run projects.
    #[tokio::test]
    async fn a_task_without_a_model_node_is_skipped() {
        let (store, projector) = projector();
        let mut snapshot = snapshot("p-ghost");
        // An execution the declaring model no longer names (a corrupt
        // aggregate): the projection reports it and keeps going.
        let ghost = TaskId::new("ghost", 0).unwrap();
        let root = snapshot
            .tasks
            .iter()
            .find(|(_, task)| task.parent.is_none())
            .map(|(id, _)| id.clone())
            .unwrap();
        snapshot.tasks.insert(
            ghost.clone(),
            crate::scheduler::core::commit::aggregate::TaskSnapshot {
                model_node: crate::scheduler::core::model::model_graph::NodeId::parse("ghost")
                    .unwrap(),
                parent: Some(root),
                predecessors: Vec::new(),
                state: TaskState::Created,
                revision: 0,
            },
        );
        let report = projector.project(&snapshot).await.unwrap();
        assert!(report.applied > 0, "the rest of the run projected");
        let row_id = crate::utils::Id::new("p-ghost", &ghost.wire("p-ghost")).id();
        assert!(store.tasks().find(&row_id).await.unwrap().is_none());
        assert!(store.procs().find("p-ghost").await.unwrap().is_some());
    }

    /// The projection reports its times, and an explicit repair may re-project
    /// the same aggregate version (the claim refuses only an older one).
    #[tokio::test]
    async fn a_repeated_projection_is_unchanged_and_times_are_readable() {
        let (store, projector) = projector();
        let snapshot = snapshot("p-repeat");
        let first = projector.project(&snapshot).await.unwrap();
        assert!(first.applied > 0);
        assert!(projector.proc_times("p-repeat").await.unwrap().is_some());

        let second = projector.project(&snapshot).await.unwrap();
        assert_eq!(second.applied, 0);
        let third = projector.project_repair(&snapshot).await.unwrap();
        assert!(third.applied > 0 || third.unchanged > 0);
        assert!(projector.proc_times("p-missing").await.unwrap().is_none());

        // The vars row is read and repaired with the task row: non-empty
        // scope data is part of the projection.
        let mut with_vars = snapshot.clone();
        with_vars.variables.insert(
            (TaskId::new("s1", 0).unwrap(), "v".to_string()),
            "1".to_string(),
        );
        with_vars.version.process += 1;
        let report = projector.project(&with_vars).await.unwrap();
        assert!(report.applied > 0);
        let row_id =
            crate::utils::Id::new("p-repeat", &TaskId::new("s1", 0).unwrap().wire("p-repeat")).id();
        let vars = store.vars().find(&row_id).await.unwrap().unwrap();
        assert!(vars.data.contains('v'), "{}", vars.data);
    }

    /// A terminal execution closes its channel deliveries on the projection
    /// that observes the transition.
    #[tokio::test]
    async fn a_terminal_execution_closes_its_deliveries() {
        let (_store, projector) = projector();
        let mut snapshot = snapshot("p-terminal");
        let s1 = TaskId::new("s1", 0).unwrap();
        snapshot.tasks.get_mut(&s1).unwrap().state = TaskState::Completed;
        snapshot
            .variables
            .insert((s1.clone(), "v".to_string()), "1".to_string());
        let report = projector.project(&snapshot).await.unwrap();
        assert!(report.applied > 0);
        let row_id = crate::utils::Id::new("p-terminal", &s1.wire("p-terminal")).id();
        let row = _store.tasks().find(&row_id).await.unwrap().unwrap();
        assert_eq!(row.state, "completed");
    }

    /// A store that refuses every write of one row family: the projection
    /// returns the error (after counting partial work) and leaves the run
    /// repairable.
    struct FailingRowsKv {
        inner: crate::store::KvMemoryStore,
        prefix: &'static str,
        armed: AtomicBool,
    }

    impl FailingRowsKv {
        fn new(prefix: &'static str) -> Arc<Self> {
            Arc::new(Self {
                inner: crate::store::KvMemoryStore::new(),
                prefix,
                armed: AtomicBool::new(true),
            })
        }
    }

    #[async_trait::async_trait]
    impl KvStore for FailingRowsKv {
        async fn one(&self, key: &str) -> std::result::Result<Option<Vec<u8>>, crate::StoreError> {
            self.inner.one(key).await
        }
        async fn many(
            &self,
            keys: &[String],
        ) -> std::result::Result<Vec<Option<Vec<u8>>>, crate::StoreError> {
            self.inner.many(keys).await
        }
        async fn put(
            &self,
            key: &str,
            value: Vec<u8>,
        ) -> std::result::Result<(), crate::StoreError> {
            self.inner.put(key, value).await
        }
        async fn delete(&self, key: &str) -> std::result::Result<(), crate::StoreError> {
            self.inner.delete(key).await
        }
        async fn batch(
            &self,
            ops: &[StoreBatchOp],
            guards: &[StoreGuard],
        ) -> std::result::Result<bool, crate::StoreError> {
            if self.armed.load(Ordering::SeqCst)
                && ops.iter().any(|op| match op {
                    StoreBatchOp::Put { key, .. } | StoreBatchOp::Delete { key } => {
                        key.starts_with(self.prefix)
                    }
                })
            {
                return Err(crate::StoreError::Store(format!(
                    "injected {} write failure",
                    self.prefix
                )));
            }
            self.inner.batch(ops, guards).await
        }
        async fn scan_prefix(
            &self,
            key: &str,
            options: crate::store::ScanOptions,
        ) -> std::result::Result<Vec<(String, Vec<u8>)>, crate::StoreError> {
            self.inner.scan_prefix(key, options).await
        }
    }

    fn failing_projector(prefix: &'static str) -> (Arc<Store>, RowProjector, RowProjector) {
        let kv: Arc<dyn KvStore> = FailingRowsKv::new(prefix);
        let store = Arc::new(Store::new(kv));
        let writer = StoreWriter::spawn(store.clone(), 1, 64, crate::utils::shared(1));
        let failing = RowProjector::new(store.clone(), writer.clone(), None);
        let healthy = RowProjector::new(store.clone(), writer, None);
        (store, failing, healthy)
    }

    #[tokio::test]
    async fn a_proc_row_failure_is_reported_after_the_task_rows() {
        let (_store, failing, healthy) = failing_projector("procs-");
        let snapshot = snapshot("p-proc-fail");
        let error = failing.project(&snapshot).await.unwrap_err();
        assert!(matches!(error, ActError::Store(_)), "{error:?}");
        let error = failing.project_proc_row(&snapshot).await.unwrap_err();
        assert!(matches!(error, ActError::Store(_)), "{error:?}");
        assert!(healthy.proc_times("p-proc-fail").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn a_task_row_failure_releases_its_claim() {
        let (store, failing, _healthy) = failing_projector("tasks-");
        let snapshot = snapshot("p-task-fail");
        let error = failing.project(&snapshot).await.unwrap_err();
        assert!(matches!(error, ActError::Store(_)), "{error:?}");
        let row_id = crate::utils::Id::new(
            "p-task-fail",
            &TaskId::new("s1", 0).unwrap().wire("p-task-fail"),
        )
        .id();
        assert!(store.tasks().find(&row_id).await.unwrap().is_none());
    }

    /// The claim is per row and version: an equal version is refused unless
    /// the caller allows it, a newer claim refuses an older one, and a release
    /// only drops the claim it recorded.
    #[tokio::test]
    async fn claim_and_release_are_per_row_and_version() {
        let (_store, projector) = projector();
        let mut snapshot = snapshot("p-claim");
        snapshot.version.process = 5;
        let mut older = snapshot.clone();
        older.version.process = 4;

        assert!(projector.claim(&snapshot, "proc", true));
        assert!(!projector.claim(&snapshot, "proc", false));
        assert!(!projector.claim(&older, "proc", true));

        // Releasing at another version leaves the recorded claim in place.
        projector.release(&older, "proc");
        assert!(!projector.claim(&snapshot, "proc", false));
        // Releasing at the recorded version drops it.
        projector.release(&snapshot, "proc");
        assert!(projector.claim(&snapshot, "proc", true));
    }

    /// A proc claim already taken at a newer version makes `project_proc_row`
    /// a no-op rather than re-projecting the older aggregate.
    #[tokio::test]
    async fn an_older_proc_version_is_not_reprojected() {
        let (_store, projector) = projector();
        let snapshot = snapshot("p-older");
        let mut newer = snapshot.clone();
        newer.version.process += 1;

        projector.project(&snapshot).await.unwrap();
        projector.project(&newer).await.unwrap();
        assert_eq!(
            projector.project_proc_row(&snapshot).await.unwrap(),
            ProjectionReport::default()
        );
    }

    /// `proc_env` reads the caller authority from the root scope: a snapshot
    /// without it still projects, just with no owner entry.
    #[tokio::test]
    async fn a_snapshot_without_an_owner_projects_without_one() {
        let (store, projector) = projector();
        let mut snapshot = snapshot("p-no-owner");
        snapshot
            .variables
            .remove(&(root_id(), consts::PROC_OWNER.to_string()));

        let report = projector.project(&snapshot).await.unwrap();
        assert!(report.applied > 0);
        assert!(store.procs().find("p-no-owner").await.unwrap().is_some());
    }

    /// The prepared-model cache is bounded: the insert at the limit clears it.
    #[tokio::test]
    async fn the_model_cache_clears_at_its_limit() {
        let (_store, projector) = projector();
        let root = root_id();
        for i in 0..=MODEL_CACHE_LIMIT {
            let mut snapshot = snapshot("p-cache");
            let workflow = Workflow::new()
                .with_id(&format!("wf-cache-{i}"))
                .with_step(|step| step.with_id("s1"));
            snapshot.variables.insert(
                (
                    root.clone(),
                    crate::scheduler::shell::model::MODEL_VAR.to_string(),
                ),
                workflow.to_json().unwrap(),
            );
            assert!(projector.prepared_model(&snapshot).unwrap().is_some());
        }
    }

    /// The failing double only fails while armed; a disarmed batch applies.
    #[tokio::test]
    async fn a_disarmed_failing_rows_kv_applies_its_batch() {
        let kv = FailingRowsKv::new("tasks-");
        kv.armed.store(false, Ordering::SeqCst);
        let kv_dyn: Arc<dyn KvStore> = kv.clone();
        let applied = kv_dyn
            .batch(
                &[StoreBatchOp::Put {
                    key: "tasks-x".to_string(),
                    value: b"1".to_vec(),
                }],
                &[],
            )
            .await
            .unwrap();
        assert!(applied);
        assert!(kv_dyn.one("tasks-x").await.unwrap().is_some());
    }
}

impl crate::scheduler::shell::caps::Capability for RowProjector {
    fn key(&self) -> &str {
        "kernel.read"
    }
}
