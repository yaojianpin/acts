use crate::{
    Event, ShareLock,
    event::Message,
    utils::{LaneRouter, shared},
};
use parking_lot::RwLock;
use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc, time::Duration};
use tokio::sync::{
    Mutex,
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};
use tracing::{debug, error, instrument};

pub type ActWorkflowMessageHandle =
    Arc<dyn Fn(Event<Message>) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Keyed workflow events. Events are routed to one ordered queue consumer per
/// process (`Message.pid`): handlers of one process run in emission order
/// (never concurrently), while different processes are dispatched
/// concurrently — a slow handler only stalls its own process. Spawning one
/// task per handler per event without the per-process serialization made
/// delivery order nondeterministic, which is why events stay ordered within
/// a process.
enum KeyEvent {
    Start(Message),
    Complete(Message),
    Message(Message),
    Error(Message),
    /// A synthetic server→client request (the snapshot variable's
    /// fetch-on-miss `req`). It rides the same ordered per-process queue and
    /// the channel filters as a `Message`, but nothing else: no
    /// starts/completes bookkeeping, no delivery row, no store write — and
    /// never the act semantics (`Message::is_act`), so a consumer cannot
    /// mistake it for an act to complete.
    Req(Message),
    /// a stored delivery row is re-sent to the single channel it belongs to
    #[cfg(feature = "delivery")]
    Delivery {
        chan_id: String,
        msg: Message,
    },
}

/// A completed (or errored) process emits no further workflow events, so the
/// worker exits right after delivering the terminal event instead of waiting
/// out the idle timeout. The idle timeout only cleans up processes that never
/// reached a terminal event (aborted/skipped/removed without emission).
fn is_terminal(event: &KeyEvent) -> bool {
    matches!(event, KeyEvent::Complete(_) | KeyEvent::Error(_))
}

/// How long an idle per-process worker stays alive before releasing itself.
const WORKER_IDLE: Duration = Duration::from_secs(30);

type Workers = Arc<RwLock<HashMap<String, PidWorker>>>;

/// One live per-process consumer: its queue sender plus the queued/dispatched
/// counters the drain barrier reads. `queued` counts the events the worker
/// accepted (a re-homing successor seeds it with the pending count it takes
/// over), `dispatched` counts the events whose handlers finished — the same
/// counter the consumer task bumps.
struct PidWorker {
    tx: UnboundedSender<KeyEvent>,
    queued: std::sync::atomic::AtomicU64,
    dispatched: Arc<std::sync::atomic::AtomicU64>,
}

/// Serializes user event handlers against scheduler-lane work for the same
/// process. Per-pid emitter workers already order handlers among themselves;
/// this gate also preserves the old single-loop barrier between a scheduler
/// job and handlers reacting to its emissions.
#[derive(Clone, Debug)]
pub(crate) struct ProcessGate {
    locks: Arc<Vec<Arc<Mutex<()>>>>,
    router: Arc<LaneRouter>,
}

impl ProcessGate {
    /// A gate with its own router — tests and standalone emitters.
    pub(crate) fn new(count: usize) -> Self {
        Self::with_router(shared(count))
    }

    /// A gate routed by `router`. The lock pool is sized by the router, so
    /// `lane_index` always addresses a real lane and the scheduler queue (built
    /// on this same gate) matches the pool to it.
    pub(crate) fn with_router(router: Arc<LaneRouter>) -> Self {
        Self {
            locks: Arc::new(
                (0..router.lanes())
                    .map(|_| Arc::new(Mutex::new(())))
                    .collect(),
            ),
            router,
        }
    }

    /// This intentionally uses the same lane mapping as the scheduler (the
    /// shared [`LaneRouter`]), so a process's event handlers serialize against
    /// that process's lane.
    pub(crate) fn lane_index(&self, pid: &str) -> usize {
        self.router.lane_of(pid)
    }

    pub(crate) async fn lock(&self, pid: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.locks[self.lane_index(pid)].clone();
        lock.lock_owned().await
    }
}

/// Spawn the ordered consumer for `pid` and return its worker. Callers insert
/// it into `workers` before handing it any event (see [`Emitter::route`]);
/// the worker also uses the same choke point to re-home its queue on exit.
#[allow(clippy::too_many_arguments)]
fn spawn_pid_worker(
    workers: Workers,
    starts: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    completes: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    messages: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    errors: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    req_gate: ShareLock<Option<ReqGate>>,
    gate: ProcessGate,
    pid: String,
) -> PidWorker {
    let (tx, rx) = unbounded_channel();
    let dispatched = Arc::new(std::sync::atomic::AtomicU64::new(0));
    tokio::spawn(consume_pid_events(
        workers,
        starts,
        completes,
        messages,
        errors,
        req_gate,
        gate,
        pid,
        rx,
        dispatched.clone(),
    ));
    PidWorker {
        tx,
        queued: std::sync::atomic::AtomicU64::new(0),
        dispatched,
    }
}

/// One ordered consumer per process id. Panics of a handler future are
/// isolated: every invocation is spawned and awaited, so a panicking handler
/// neither kills the consumer nor reorders the next event of the process.
#[allow(clippy::too_many_arguments)]
async fn consume_pid_events(
    workers: Workers,
    starts: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    completes: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    messages: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    errors: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    req_gate: ShareLock<Option<ReqGate>>,
    gate: ProcessGate,
    pid: String,
    mut rx: UnboundedReceiver<KeyEvent>,
    dispatched: Arc<std::sync::atomic::AtomicU64>,
) {
    use std::sync::atomic::Ordering;
    loop {
        let recv = tokio::time::timeout(WORKER_IDLE, rx.recv()).await;
        let Some(event) = recv.unwrap_or(None) else {
            break;
        };
        let terminal = is_terminal(&event);
        match event {
            KeyEvent::Start(item) => {
                let gate = gate.lock(&item.pid).await;
                dispatch_key_event(&starts, item).await;
                drop(gate);
            }
            KeyEvent::Complete(item) => {
                let gate = gate.lock(&item.pid).await;
                dispatch_key_event(&completes, item).await;
                drop(gate);
            }
            KeyEvent::Message(item) => {
                let gate = gate.lock(&item.pid).await;
                dispatch_key_event(&messages, item).await;
                drop(gate);
            }
            KeyEvent::Error(item) => {
                let gate = gate.lock(&item.pid).await;
                dispatch_key_event(&errors, item).await;
                drop(gate);
            }
            KeyEvent::Req(item) => {
                let gate = gate.lock(&item.pid).await;
                dispatch_req_event(&messages, &req_gate, item).await;
                drop(gate);
            }
            #[cfg(feature = "delivery")]
            KeyEvent::Delivery { chan_id, msg } => {
                let gate = gate.lock(&msg.pid).await;
                dispatch_delivery(&messages, &chan_id, msg).await;
                drop(gate);
            }
        }
        dispatched.fetch_add(1, Ordering::Release);
        if terminal {
            break;
        }
    }
    // Exit (terminal event, or the idle timeout). Close the routing gate under
    // the write lock first: `route` holds the read lock across its `send`, so
    // once this removal wins no event can still be accepted by this worker.
    // Events already accepted but not yet dequeued are then re-homed to a
    // fresh worker instead of dropped with `rx` — covering the window where a
    // delivery (e.g. a retry-timer re-send) or completion arrives right after
    // the terminal event. Re-homing under the same lock keeps their order
    // ahead of any event routed after the removal.
    {
        let mut map = workers.write();
        map.remove(&pid);
        let mut pending = Vec::new();
        while let Ok(event) = rx.try_recv() {
            pending.push(event);
        }
        if !pending.is_empty() {
            let pending_len = pending.len();
            let successor = spawn_pid_worker(
                workers.clone(),
                starts.clone(),
                completes.clone(),
                messages.clone(),
                errors.clone(),
                req_gate.clone(),
                gate.clone(),
                pid.clone(),
            );
            // The pending events were already counted queued on this (dying)
            // worker; the successor owns their dispatching now, so its own
            // counters must cover them for the drain barrier to converge.
            successor
                .queued
                .fetch_add(pending_len as u64, std::sync::atomic::Ordering::Relaxed);
            for event in pending {
                let _ = successor.tx.send(event);
            }
            map.insert(pid.clone(), successor);
        }
    }
}

/// Run one handler invocation. The spawn isolates a panicking handler from
/// the consumer task; awaiting the handle keeps the per-process order.
async fn run_handle(handle: ActWorkflowMessageHandle, event: Event<Message>) {
    let result = tokio::spawn(async move { handle(event).await }).await;
    if let Err(payload) = result
        && payload.is_panic()
    {
        error!("event handler panicked");
    }
}

/// Deliver a stored delivery row to the single channel handler it belongs to.
/// When no handler is registered under the channel (it unsubscribed) the row
/// is dropped — it stays in the store and will be retried later.
#[cfg(feature = "delivery")]
async fn dispatch_delivery(
    handlers: &ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    chan_id: &str,
    item: Message,
) {
    let Some(handle) = handlers.read().get(chan_id).cloned() else {
        debug!(chan = %chan_id, "delivery channel handler not found");
        return;
    };
    let event = Event::from_inner(item);
    run_handle(handle, event).await;
}

/// Invoke every registered handler for `item`, in registration order per
/// event, each isolated by its own task.
async fn dispatch_key_event(
    handlers: &ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    item: Message,
) {
    let handles: Vec<_> = handlers.read().values().cloned().collect();
    for handle in handles {
        let event = Event::from_inner(item.clone());
        run_handle(handle, event).await;
    }
}

/// Deliver a `req` to the channels the req gate admits — the gate answers
/// "may the subject of this channel see this request?" (see [`ReqGate`]).
/// Without a gate — an engine without a user registry — every matching
/// channel sees the request. A withheld request does not reach the channel
/// handler at all: the provider never learns of a request it may not answer.
async fn dispatch_req_event(
    handlers: &ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    req_gate: &ShareLock<Option<ReqGate>>,
    item: Message,
) {
    let gate = req_gate.read().clone();
    // the map guard must not span the awaits below (a raw lock is not Send)
    let entries: Vec<(String, ActWorkflowMessageHandle)> = handlers
        .read()
        .iter()
        .map(|(chan_id, handle)| (chan_id.clone(), handle.clone()))
        .collect();
    for (chan_id, handle) in entries {
        if let Some(gate) = &gate {
            let admitted = gate(chan_id.clone(), item.clone()).await;
            if !admitted {
                debug!(chan = %chan_id, "req withheld by the gate");
                continue;
            }
        }
        // the req gate above is this event's authorization: the origin mark
        // keeps a snapshot request out of the resource gate and every request
        // out of the ack/redelivery store. A `ui` envelope is still
        // resource-gated there by its rn/owner/assignee.
        let event = Event::from_req(item.clone());
        run_handle(handle, event).await;
    }
}

/// The fetch-request admission gate: may the channel of this subject see
/// this request? Wired by the engine when its ACL manages users — the gate
/// answers whether the subject's context names the provider the request
/// asks, so a request never reaches a provider of another identity. See
/// [`crate::acl::AccessControl::principal_of`].
pub(crate) type ReqGate =
    Arc<dyn Fn(String, Message) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// The message-delivery admission gate: may the channel of subject `subject`
/// see this workflow message? Wired by the engine when its ACL manages users
/// — the gate answers the subject's resource (`rn`) grants against the
/// message's model, so a stream of workflow messages stays a read of the
/// resources its subject owns. See [`crate::acl::AccessControl::principal_of`].
pub(crate) type MsgGate = Arc<
    dyn for<'a> Fn(&'a str, &'a Message) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>
        + Send
        + Sync,
>;

pub struct Emitter {
    starts: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    completes: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,

    messages: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,
    errors: ShareLock<HashMap<String, ActWorkflowMessageHandle>>,

    workers: Workers,
    process_gate: ProcessGate,
    /// The `req` admission gate (see [`ReqGate`]); `None` — no user registry
    /// — delivers to every channel whose filters match.
    req_gate: ShareLock<Option<ReqGate>>,
    /// The message-delivery admission gate (see [`MsgGate`]); `None` — no
    /// user registry — delivers to every channel whose filters match.
    msg_gate: ShareLock<Option<MsgGate>>,
}

impl std::fmt::Debug for Emitter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Emitter").finish()
    }
}

impl Default for Emitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Emitter {
    pub fn new() -> Self {
        Self::with_process_gate(ProcessGate::new(1))
    }

    pub(crate) fn with_process_gate(process_gate: ProcessGate) -> Self {
        Self {
            messages: Arc::new(RwLock::new(HashMap::new())),
            starts: Arc::new(RwLock::new(HashMap::new())),
            completes: Arc::new(RwLock::new(HashMap::new())),
            errors: Arc::new(RwLock::new(HashMap::new())),
            process_gate,
            workers: Arc::new(RwLock::new(HashMap::new())),
            req_gate: Arc::new(RwLock::new(None)),
            msg_gate: Arc::new(RwLock::new(None)),
        }
    }

    /// Wire (or unwire) the fetch-request admission gate; the engine sets it
    /// once at start when its ACL manages users (see [`ReqGate`]).
    pub(crate) fn set_req_gate(&self, gate: Option<ReqGate>) {
        *self.req_gate.write() = gate;
    }

    /// Wire (or unwire) the message-delivery admission gate; the engine sets
    /// it once at start when its ACL manages users (see [`MsgGate`]).
    pub(crate) fn set_msg_gate(&self, gate: Option<MsgGate>) {
        *self.msg_gate.write() = gate;
    }

    /// The gate in force, if any — the delivery paths consult it per message
    /// (an `Arc` clone per read keeps the map guard out of the await).
    pub(crate) fn msg_gate(&self) -> Option<MsgGate> {
        self.msg_gate.read().clone()
    }

    #[cfg(test)]
    pub fn reset(&self) {
        self.messages.write().clear();
        self.starts.write().clear();
        self.completes.write().clear();
        self.errors.write().clear();
    }

    pub fn on_message<F, Fut>(&self, key: &str, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let f: ActWorkflowMessageHandle = Arc::new(move |e| Box::pin(f(e)));
        self.messages
            .write()
            .entry(key.to_string())
            .and_modify(|v| *v = f.clone())
            .or_insert(f);
    }

    pub fn on_start<F, Fut>(&self, key: &str, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let f: ActWorkflowMessageHandle = Arc::new(move |e| Box::pin(f(e)));
        self.starts
            .write()
            .entry(key.to_string())
            .and_modify(|v| *v = f.clone())
            .or_insert(f);
    }

    pub fn on_complete<F, Fut>(&self, key: &str, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let f: ActWorkflowMessageHandle = Arc::new(move |e| Box::pin(f(e)));
        self.completes
            .write()
            .entry(key.to_string())
            .and_modify(|v| *v = f.clone())
            .or_insert(f);
    }

    pub fn on_error<F, Fut>(&self, key: &str, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let f: ActWorkflowMessageHandle = Arc::new(move |e| Box::pin(f(e)));
        self.errors
            .write()
            .entry(key.to_string())
            .and_modify(|v| *v = f.clone())
            .or_insert(f);
    }

    /// Route one workflow event to the ordered consumer of its process,
    /// starting the consumer on first use.
    ///
    /// A send that fails means that sender's receiver is gone — its worker
    /// task ended without the exit path that replaces the entry (the task was
    /// dropped, e.g. the runtime was aborted) — so the entry is never written
    /// into and left: it is replaced by a fresh worker that the event is then
    /// handed to.
    fn route(&self, mut event: KeyEvent) {
        use std::sync::atomic::Ordering;
        let pid = match &event {
            KeyEvent::Start(m)
            | KeyEvent::Complete(m)
            | KeyEvent::Message(m)
            | KeyEvent::Error(m)
            | KeyEvent::Req(m) => m.pid.clone(),
            #[cfg(feature = "delivery")]
            KeyEvent::Delivery { msg, .. } => msg.pid.clone(),
        };
        {
            let workers = self.workers.read();
            if let Some(worker) = workers.get(&pid) {
                match worker.tx.send(event) {
                    Ok(()) => {
                        worker.queued.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                    // the worker exited between the read and the send (idle
                    // timeout or terminal event) — re-create it below
                    Err(err) => event = err.0,
                }
            }
        }
        let mut workers = self.workers.write();
        if let Some(worker) = workers.get(&pid) {
            match worker.tx.send(event) {
                Ok(()) => {
                    worker.queued.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                // a stale entry: this sender's worker is gone without having
                // re-homed its queue, so the entry must be replaced instead of
                // accepting an event nobody will ever read
                Err(err) => event = err.0,
            }
        }
        let worker = spawn_pid_worker(
            self.workers.clone(),
            self.starts.clone(),
            self.completes.clone(),
            self.messages.clone(),
            self.errors.clone(),
            self.req_gate.clone(),
            self.process_gate(),
            pid.clone(),
        );
        // The receiver was created one line above: its send cannot fail (it
        // is gone only if the just-spawned task never got to run — no runtime
        // left — and then there is no queue left to re-home the event to
        // either). Holding the write lock across the send mirrors the read
        // path: an event is counted queued by the same lock holder that
        // accepted it.
        let _ = worker.tx.send(event);
        worker.queued.fetch_add(1, Ordering::Relaxed);
        workers.insert(pid, worker);
    }

    pub(crate) fn process_gate(&self) -> ProcessGate {
        self.process_gate.clone()
    }

    /// Wait until every event queued for `pid` has had its handlers run,
    /// bounded by `timeout`. The cross-process causal seam: a run whose
    /// continuation another run's terminal event unlocks (the subflow
    /// hand-back) fences here, so a subscriber reads the child's stream and
    /// completion before the parent's next event — the per-process workers
    /// alone order only one process's events. Best-effort: a subscriber that
    /// never returns costs the fence its timeout, never the run's progress.
    /// `true` when the queue was empty or drained in time.
    pub(crate) async fn drain(&self, pid: &str, timeout: Duration) -> bool {
        use std::sync::atomic::Ordering;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let snapshot = self.workers.read().get(pid).map(|worker| {
                (
                    worker.queued.load(Ordering::Acquire),
                    worker.dispatched.load(Ordering::Acquire),
                )
            });
            match snapshot {
                // No live consumer: a worker only exits with everything it
                // accepted dispatched (or re-homes the pending events to a
                // fresh entry, which the next poll reads).
                None => return true,
                Some((queued, dispatched)) if dispatched >= queued => return true,
                _ => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[instrument(skip(self, state), fields(pid = %state.pid, tid = %state.tid, mid = %state.mid))]
    pub fn emit_start_event(&self, state: &Message) {
        debug!(state = %state.state, "start event emitted");
        self.route(KeyEvent::Start(state.clone()));
    }

    #[instrument(skip(self, state), fields(pid = %state.pid, tid = %state.tid, mid = %state.mid))]
    pub fn emit_complete_event(&self, state: &Message) {
        debug!(state = %state.state, "complete event emitted");
        self.route(KeyEvent::Complete(state.clone()));
    }

    #[instrument(skip(self, msg), fields(pid = %msg.pid, tid = %msg.tid, mid = %msg.mid))]
    pub fn emit_message(&self, msg: &Message) {
        debug!("message emitted");
        self.route(KeyEvent::Message(msg.clone()));
    }

    /// Emit a synthetic server→client request (the snapshot variable's
    /// fetch-on-miss `req`). Unlike [`Self::emit_message`] it carries no
    /// workflow semantics: no starts/completes bookkeeping, no delivery row,
    /// no store write — only the channels whose filters match see it, so a
    /// consumer cannot mistake it for an act to complete.
    #[instrument(skip(self, msg), fields(pid = %msg.pid, tid = %msg.tid, mid = %msg.mid))]
    pub fn emit_req(&self, msg: &Message) {
        debug!("req emitted");
        self.route(KeyEvent::Req(msg.clone()));
    }

    /// Re-send a stored delivery row only to the channel it belongs to
    /// (`chan_id`), not to every matching channel handler.
    #[cfg(feature = "delivery")]
    #[instrument(skip(self, msg), fields(pid = %msg.pid, tid = %msg.tid, mid = %msg.mid))]
    pub fn emit_delivery(&self, chan_id: &str, msg: &Message) {
        debug!(chan = %chan_id, "delivery emitted");
        self.route(KeyEvent::Delivery {
            chan_id: chan_id.to_string(),
            msg: msg.clone(),
        });
    }

    #[instrument(skip(self, state), fields(pid = %state.pid, tid = %state.tid, mid = %state.mid))]
    pub fn emit_error(&self, state: &Message) {
        debug!(state = %state.state, "error event emitted");
        self.route(KeyEvent::Error(state.clone()));
    }

    pub fn remove(&self, key: &str) {
        let mut starts = self.starts.write();
        if starts.contains_key(key) {
            starts.remove(key);
        }

        let mut completes = self.completes.write();
        if completes.contains_key(key) {
            completes.remove(key);
        }

        let mut errors = self.errors.write();
        if errors.contains_key(key) {
            errors.remove(key);
        }

        let mut messages = self.messages.write();
        if messages.contains_key(key) {
            messages.remove(key);
        }
    }

    pub(crate) fn close(&self) {
        self.messages.write().clear();
        self.starts.write().clear();
        self.completes.write().clear();
        self.errors.write().clear();
        // Dropping every sender closes the per-process queues; the workers
        // exit on the closed channel and remove themselves.
        self.workers.write().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "delivery")]
    use crate::Vars;

    fn message(pid: &str) -> Message {
        Message {
            pid: pid.to_string(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn an_emitter_debugs_and_a_reset_drops_every_handler() {
        let emitter = Emitter::new();
        assert_eq!(format!("{emitter:?}"), "Emitter");
        let emitter = Emitter::default();
        emitter.on_message("k", |_| async {});
        emitter.on_start("k", |_| async {});
        emitter.on_complete("k", |_| async {});
        emitter.on_error("k", |_| async {});
        emitter.reset();
        // after the reset the handler maps are empty, so the event has no
        // receiver to reach
        emitter.emit_message(&message("p1"));
        emitter.emit_start_event(&message("p1"));
        emitter.emit_complete_event(&message("p1"));
        emitter.emit_error(&message("p1"));
    }

    #[test]
    fn a_process_gate_sizes_its_lock_pool_from_the_router() {
        let gate = ProcessGate::new(4);
        assert!(gate.lane_index("pid") < 4);
        assert_eq!(format!("{gate:?}"), format!("{gate:?}"));
    }

    #[cfg(feature = "delivery")]
    #[tokio::test]
    async fn a_delivery_without_a_channel_handler_is_dropped() {
        let handlers: ShareLock<HashMap<String, ActWorkflowMessageHandle>> =
            Arc::new(RwLock::new(HashMap::new()));
        dispatch_delivery(&handlers, "unsubscribed", message("p1")).await;
    }

    #[tokio::test]
    async fn remove_drops_a_handler_from_every_map() {
        let emitter = Emitter::new();
        emitter.on_start("k", |_| async {});
        emitter.on_complete("k", |_| async {});
        emitter.on_error("k", |_| async {});
        emitter.on_message("k", |_| async {});
        emitter.remove("k");
        // and the second removal takes the "not there" path
        emitter.remove("k");
        assert!(emitter.starts.read().is_empty());
        assert!(emitter.completes.read().is_empty());
        assert!(emitter.errors.read().is_empty());
        assert!(emitter.messages.read().is_empty());
    }

    #[cfg(feature = "delivery")]
    #[tokio::test]
    async fn a_delivery_written_in_both_maps_keeps_its_scope() {
        // A `Delivery` is routed by its message's pid, not by the channel.
        let mut msg = message("p1");
        msg.inputs = Vars::new().with("options", Vars::new().with("tag", "vip"));
        let emitter = Emitter::new();
        emitter.emit_delivery("chan-1", &msg);
    }

    /// Two routes race on a stale (closed) worker entry: the first to reach
    /// the write lock replaces it, and the second finds the fresh sender and
    /// hands its event over instead of spawning a third worker.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_route_finds_the_replacement_worker() {
        let emitter = Arc::new(Emitter::new());
        let (tx, rx) = unbounded_channel();
        drop(rx);
        emitter.workers.write().insert(
            "race".to_string(),
            PidWorker {
                tx,
                queued: std::sync::atomic::AtomicU64::new(0),
                dispatched: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            },
        );

        let handle = tokio::runtime::Handle::current();
        // Hold the read lock so neither sender can reach the write lock
        // before both have observed the closed sender.
        let read = emitter.workers.read();
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let emitter = emitter.clone();
                let barrier = barrier.clone();
                let handle = handle.clone();
                std::thread::spawn(move || {
                    let _enter = handle.enter();
                    barrier.wait();
                    emitter.emit_message(&message("race"));
                })
            })
            .collect();
        barrier.wait();
        std::thread::sleep(Duration::from_millis(100));
        drop(read);
        for thread in threads {
            thread.join().unwrap();
        }
    }

    /// The fetch-request gate: a `req` reaches only the channels its gate
    /// admits; without a gate every matching channel sees it.
    #[tokio::test]
    async fn a_req_reaches_only_the_channels_the_gate_admits() {
        let emitter = Emitter::new();

        // a synthetic registry: "alice" reads t1 only, "bob" nothing
        emitter.set_req_gate(Some(Arc::new(|chan_id: String, msg: Message| {
            Box::pin(async move {
                let subject = chan_id.split('/').next().unwrap_or("");
                let scope = msg.inputs.get::<String>("scope").unwrap_or_default();
                subject == "alice" && scope == "t1"
            }) as Pin<Box<dyn Future<Output = bool> + Send>>
        })));

        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let alice_seen = seen.clone();
        emitter.on_message("alice/c1", move |_e| {
            let seen = alice_seen.clone();
            async move {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let bob_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bob_in_channel = bob_seen.clone();
        emitter.on_message("bob/c1", move |_e| {
            let seen = bob_in_channel.clone();
            async move {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        });

        let mut req = message("p1");
        req.r#type = "req".into();
        req.uses = Some("profile".into());
        req.inputs.set("scope", "t1");
        emitter.emit_req(&req);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while seen.load(std::sync::atomic::Ordering::SeqCst) < 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "alice's channel must receive the admitted request"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            bob_seen.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "bob's channel must never see a scope it cannot read"
        );

        // a scope alice does not read reaches nobody
        req.inputs.set("scope", "t2");
        emitter.emit_req(&req);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "alice sees only t1"
        );
        assert_eq!(bob_seen.load(std::sync::atomic::Ordering::SeqCst), 0);

        // removing the gate reopens the channel face
        emitter.set_req_gate(None);
        emitter.emit_req(&req);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while bob_seen.load(std::sync::atomic::Ordering::SeqCst) < 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "without a gate every channel sees the request"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}
