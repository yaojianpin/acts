#[cfg(feature = "delivery")]
use crate::Result;
#[cfg(feature = "delivery")]
use crate::event::DeliveryTarget;
use crate::{Event, Message, Vars, event::ActWorkflowMessageHandle, scheduler::Runtime, utils};
use std::pin::Pin;
use std::sync::Arc;
use tracing::{debug, warn};
#[cfg(feature = "delivery")]
use tracing::{error, info};

/// channel match filters: (type, state, uses, rn, options) globs
type GlobSet = (
    globset::GlobMatcher,
    globset::GlobMatcher,
    globset::GlobMatcher,
    globset::GlobMatcher,
    Vec<(String, globset::GlobMatcher)>,
);

/// Compile one channel's declared filters. Shared by the live channel
/// ([`Channel::channel`]) and the persisted-subscription loader, which
/// rebuilds the same match a reconnecting client would register.
pub(crate) fn glob_set(r#type: &str, state: &str, uses: &str, rn: &str, options: &Vars) -> GlobSet {
    let opt_globs: Vec<(String, globset::GlobMatcher)> = options
        .iter()
        .filter_map(|(k, v)| {
            v.as_str()
                .and_then(|pattern| globset::Glob::new(pattern).ok())
                .map(|g| (k.clone(), g.compile_matcher()))
        })
        .collect();
    (
        compile_glob(r#type, "type"),
        compile_glob(state, "state"),
        compile_glob(uses, "uses"),
        compile_glob(rn, "rn"),
        opt_globs,
    )
}

#[derive(Debug, Clone)]
pub struct ChannelOptions {
    /// The channel key this subscription registers under. The transports
    /// compose it with the caller's subject
    /// ([`ChannelOptions::subscription_id`]) so two callers naming the same
    /// client id cannot take over each other's channel; the filters below stay
    /// self-declared either way, and a message is delivered to every channel
    /// whose filters match it.
    pub id: String,

    /// need ack the message — the channel's deliveries are stored and
    /// re-sent until acked (the `delivery` feature; without it the field
    /// does not exist and a channel is a transient dispatch only)
    #[cfg(feature = "delivery")]
    pub ack: bool,

    /// use the glob pattern to match the message type
    /// eg. {workflow,step,branch,req,msg,notice,assignment}
    pub r#type: String,
    /// use the glob pattern to match the message state
    /// eg. {created,completed}
    pub state: String,

    /// use the glob pattern to match the message uses
    pub uses: String,

    /// use the glob pattern to match the message's resource name (`rn`) —
    /// the layered subscription a client narrows to within its own grants:
    /// the delivery gate answers the subject's policy first, this filter
    /// then narrows what it keeps (see `doc/design/message-rn-scope.md`)
    pub rn: String,

    /// use the custom glob pattern
    pub options: Vars,
}

impl Default for ChannelOptions {
    fn default() -> Self {
        Self {
            id: utils::shortid(),
            #[cfg(feature = "delivery")]
            ack: false,
            r#type: "*".to_string(),
            state: "*".to_string(),
            uses: "*".to_string(),
            rn: "*".to_string(),
            options: Vars::new(),
        }
    }
}

impl ChannelOptions {
    /// The channel key of one client's subscription: `{subject}/{client_id}`.
    ///
    /// The key is what the emitter registry holds a channel's handler under,
    /// and a registration under an existing key *replaces* that handler
    /// (`Emitter::on_message`) — so it has to carry the subject. Under a bare
    /// client id a second caller subscribing with the same id would take over
    /// the first caller's channel and receive its messages, including the
    /// redeliveries it never acked. A user name carrying the separator is
    /// refused when the user is written, so the prefix is never ambiguous.
    pub fn subscription_id(subject: &str, client_id: &str) -> String {
        format!("{subject}/{client_id}")
    }
    pub fn pattern(&self) -> String {
        let mut options = Vars::new()
            .with("type", self.r#type.clone())
            .with("state", self.state.clone())
            .with("uses", self.uses.clone())
            .with("rn", self.rn.clone());
        #[cfg(feature = "delivery")]
        options.set("ack", self.ack);

        for (key, value) in self.options.iter() {
            options.set(key, value);
        }
        options.to_string()
    }
}

/// Just a export struct for the event::Emitter
///
pub struct Channel {
    runtime: Arc<Runtime>,
    /// Whether the channel requires acks (`delivery` feature).
    #[cfg(feature = "delivery")]
    ack: bool,
    chan_id: String,
    /// The declared-filters pattern the channel's delivery rows carry
    /// (`delivery` feature).
    #[cfg(feature = "delivery")]
    pattern: String,
    glob: GlobSet,
    /// The declared filters the channel was built with — the persisted
    /// subscription row's content (the compiled `glob` is its match).
    #[cfg(feature = "delivery")]
    options: ChannelOptions,
    /// The subscribing principal's subject, set by the transport that
    /// authenticated it ([`Self::subscription`]). `None` — an engine-side
    /// channel — stays outside the message-delivery gate.
    subject: Option<String>,
}

impl Channel {
    pub fn new(rt: &Arc<Runtime>) -> Self {
        Self::channel(rt, &ChannelOptions::default())
    }

    /// create a emit channel to receive message
    /// if the message is not received by client, the engine will re-send at the next time interval
    #[allow(clippy::self_named_constructors)]
    pub fn channel(rt: &Arc<Runtime>, options: &ChannelOptions) -> Self {
        debug!("channel created");
        Self {
            runtime: rt.clone(),
            #[cfg(feature = "delivery")]
            ack: options.ack,
            chan_id: options.id.clone(),
            #[cfg(feature = "delivery")]
            pattern: options.pattern(),
            glob: glob_set(
                &options.r#type,
                &options.state,
                &options.uses,
                &options.rn,
                &options.options,
            ),
            #[cfg(feature = "delivery")]
            options: options.clone(),
            subject: None,
        }
    }

    /// The channel of one caller's subscription: the transport builds it from
    /// the principal it authenticated, so the delivery gate can answer the
    /// subject's resource grants per message. Engine-side channels
    /// ([`Self::channel`], [`Self::new`]) carry no subject — they are the
    /// engine's own reads, not a caller's, and stay ungated.
    pub fn subscription(rt: &Arc<Runtime>, subject: &str, options: &ChannelOptions) -> Self {
        let mut channel = Self::channel(rt, options);
        channel.subject = Some(subject.to_string());
        channel
    }

    ///  Receive act message
    ///
    /// Example
    /// ```rust,no_run
    /// use acts::{Engine, Principal, Workflow, Vars, Message};
    ///
    /// #[tokio::main]
    /// async fn main() {
    ///     let engine = Engine::builder().start().await.unwrap();
    ///     let workflow = Workflow::new().with_id("m1").with_step(|step| {
    ///             step.with_id("step1").with_uses("acts.core.irq", Vars::new().with("var1", 10))
    ///     });
    ///
    ///     engine.channel().on_message(move |e| async move {
    ///         if let Some(uses) = &e.uses && e.r#type == "step" && uses == "acts.core.irq" {
    ///             println!("act message: state={} inputs={:?} outputs={:?}", e.state, e.inputs, e.outputs);
    ///         }
    ///     });
    ///     let exec = engine.executor(&Principal::unrestricted());
    ///     exec.model().deploy(&workflow, None).await.expect("fail to deploy workflow");
    ///     let mut vars = Vars::new();
    ///     vars.set("pid", "w1");
    ///     exec.proc().start(&workflow.id, vars).await.unwrap();
    /// }
    /// ```
    pub fn on_message<F, Fut>(self: &Arc<Self>, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let glob = self.glob.clone();
        #[cfg(feature = "delivery")]
        let target_glob = glob.clone();
        let runtime = self.runtime.clone();
        #[cfg(feature = "delivery")]
        let ack = self.ack;
        let chan_id = self.chan_id.clone();
        #[cfg(feature = "delivery")]
        let pattern = self.pattern.clone();
        let subject = self.subject.clone();
        let handle: ActWorkflowMessageHandle =
            Arc::new(move |e| -> Pin<Box<dyn Future<Output = ()> + Send>> { Box::pin(f(e)) });
        let chan = chan_id.clone();
        self.runtime.emitter().on_message(&self.chan_id, move |e| {
            debug!(chan = %chan, "on message");
            let glob = glob.clone();
            let runtime = runtime.clone();
            let handle = handle.clone();
            let chan_id = chan_id.clone();
            #[cfg(feature = "delivery")]
            let pattern = pattern.clone();
            let subject = subject.clone();
            async move {
                let ctx = DeliveryContext {
                    glob: &glob,
                    runtime: &runtime,
                    #[cfg(feature = "delivery")]
                    ack,
                    chan_id: &chan_id,
                    #[cfg(feature = "delivery")]
                    pattern: &pattern,
                    subject: subject.as_deref(),
                };
                deliver(&ctx, &handle, e).await;
            }
        });
        // The outbox publisher creates this channel's delivery row before the
        // record is confirmed. Registration is what makes "which deliveries
        // must exist" answerable without an online dispatch: an ack channel
        // that matches the message owns a row, whether or not its handler is
        // fast enough to run before a crash.
        #[cfg(feature = "delivery")]
        self.runtime.delivery_targets().register(DeliveryTarget {
            chan_id: self.chan_id.clone(),
            pattern: self.pattern.clone(),
            ack: self.ack,
            subject: self.subject.clone(),
            matches: Arc::new(move |msg: &Message| {
                is_match(&target_glob, &Event::from_inner(msg.clone()))
            }),
        });
        // A caller's subscription outlives the stream that opened it: its
        // store row is the absence record (a restart or a client away from
        // the keyboard keeps its delivery coverage, and the same channel key
        // re-registering hands the backlog over). The target registered
        // above IS that coverage — the registry does not care whether a
        // handler is attached. An engine-side channel is not persisted.
        #[cfg(feature = "delivery")]
        if let Some(subject) = &self.subject {
            // The store write rides its own task: registration must not wait
            // on a disk round trip, and a store failure costs only the
            // restart-coverage (the in-memory registry already covers this
            // process) — logged, not fatal.
            let runtime = self.runtime.clone();
            let o = &self.options;
            let now = utils::time::time_millis();
            let row = crate::store::data::Channel {
                id: self.chan_id.clone(),
                subject: subject.clone(),
                r#type: o.r#type.clone(),
                state: o.state.clone(),
                uses: o.uses.clone(),
                rn: o.rn.clone(),
                options: o.options.to_string(),
                ack: self.ack,
                create_time: now,
                update_time: now,
                timestamp: now,
                v: <crate::store::data::Channel as crate::store::DbCollectionIden>::version(),
            };
            tokio::spawn(async move {
                let store = runtime.store();
                if let Err(err) = store
                    .collection::<crate::store::data::Channel>()
                    .upsert(&row)
                    .await
                {
                    tracing::warn!(error = %err, "subscription persistence failed");
                }
            });
        }
    }

    pub fn on_start<F, Fut>(self: &Arc<Self>, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let glob = self.glob.clone();
        let runtime = self.runtime.clone();
        #[cfg(feature = "delivery")]
        let ack = self.ack;
        let chan_id = self.chan_id.clone();
        #[cfg(feature = "delivery")]
        let pattern = self.pattern.clone();
        let subject = self.subject.clone();
        let handle: ActWorkflowMessageHandle =
            Arc::new(move |e| -> Pin<Box<dyn Future<Output = ()> + Send>> { Box::pin(f(e)) });
        self.runtime.emitter().on_start(&self.chan_id, move |e| {
            let glob = glob.clone();
            let runtime = runtime.clone();
            let handle = handle.clone();
            let chan_id = chan_id.clone();
            #[cfg(feature = "delivery")]
            let pattern = pattern.clone();
            let subject = subject.clone();
            async move {
                let ctx = DeliveryContext {
                    glob: &glob,
                    runtime: &runtime,
                    #[cfg(feature = "delivery")]
                    ack,
                    chan_id: &chan_id,
                    #[cfg(feature = "delivery")]
                    pattern: &pattern,
                    subject: subject.as_deref(),
                };
                deliver(&ctx, &handle, e).await;
            }
        });
    }

    pub fn on_complete<F, Fut>(self: &Arc<Self>, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let glob = self.glob.clone();
        let runtime = self.runtime.clone();
        #[cfg(feature = "delivery")]
        let ack = self.ack;
        let chan_id = self.chan_id.clone();
        #[cfg(feature = "delivery")]
        let pattern = self.pattern.clone();
        let subject = self.subject.clone();
        let handle: ActWorkflowMessageHandle =
            Arc::new(move |e| -> Pin<Box<dyn Future<Output = ()> + Send>> { Box::pin(f(e)) });
        let chan = chan_id.clone();
        self.runtime.emitter().on_complete(&self.chan_id, move |e| {
            debug!(chan = %chan, "on complete");
            let glob = glob.clone();
            let runtime = runtime.clone();
            let handle = handle.clone();
            let chan_id = chan_id.clone();
            #[cfg(feature = "delivery")]
            let pattern = pattern.clone();
            let subject = subject.clone();
            async move {
                let ctx = DeliveryContext {
                    glob: &glob,
                    runtime: &runtime,
                    #[cfg(feature = "delivery")]
                    ack,
                    chan_id: &chan_id,
                    #[cfg(feature = "delivery")]
                    pattern: &pattern,
                    subject: subject.as_deref(),
                };
                deliver(&ctx, &handle, e).await;
            }
        });
    }

    pub fn on_error<F, Fut>(self: &Arc<Self>, f: F)
    where
        F: Fn(Event<Message>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let glob = self.glob.clone();
        let runtime = self.runtime.clone();
        #[cfg(feature = "delivery")]
        let ack = self.ack;
        let chan_id = self.chan_id.clone();
        #[cfg(feature = "delivery")]
        let pattern = self.pattern.clone();
        let subject = self.subject.clone();
        let handle: ActWorkflowMessageHandle =
            Arc::new(move |e| -> Pin<Box<dyn Future<Output = ()> + Send>> { Box::pin(f(e)) });
        self.runtime.emitter().on_error(&self.chan_id, move |e| {
            let glob = glob.clone();
            let runtime = runtime.clone();
            let handle = handle.clone();
            let chan_id = chan_id.clone();
            #[cfg(feature = "delivery")]
            let pattern = pattern.clone();
            let subject = subject.clone();
            async move {
                let ctx = DeliveryContext {
                    glob: &glob,
                    runtime: &runtime,
                    #[cfg(feature = "delivery")]
                    ack,
                    chan_id: &chan_id,
                    #[cfg(feature = "delivery")]
                    pattern: &pattern,
                    subject: subject.as_deref(),
                };
                deliver(&ctx, &handle, e).await;
            }
        });
    }

    /// Deregister this channel's handler from the engine emitter.
    ///
    /// Transport layers (SSE, gRPC, ...) must call this when a client
    /// disconnects, otherwise dead handlers accumulate in the emitter map:
    /// every future message pays glob matching plus ack-delivery store
    /// writes for channels nobody listens on anymore. A caller's
    /// subscription keeps its delivery target after the handler is gone —
    /// that is the absent subscriber's coverage, and only `msg:unsub` ends
    /// it; an engine-side channel has no such coverage and is removed whole.
    pub fn close(&self) {
        self.runtime.emitter().remove(&self.chan_id);
        #[cfg(feature = "delivery")]
        if self.subject.is_none() {
            self.runtime.delivery_targets().unregister(&self.chan_id);
        }
    }
}

/// The delivery seam one channel registered: the compiled filters, the
/// runtime facilities, the channel identity and its ack contract — the
/// arguments `deliver` reads on every event, bundled so the registration
/// closures capture one value.
struct DeliveryContext<'a> {
    glob: &'a GlobSet,
    runtime: &'a Arc<Runtime>,
    #[cfg(feature = "delivery")]
    ack: bool,
    chan_id: &'a str,
    /// The declared-filters pattern the channel's delivery rows carry
    /// (`delivery` feature).
    #[cfg(feature = "delivery")]
    pattern: &'a str,
    /// The subscribing principal's subject (`None` — an engine-side
    /// channel): the message-delivery gate answers it per message.
    subject: Option<&'a str>,
}

/// May the channel of this event's subject see the message at all? The
/// subscribing subject's resource grants decide before any delivery is
/// stored or handed over: a channel whose subject does not own the
/// message's resource never sees it, in the online dispatch and on a
/// redelivery alike — so no retry ever re-sends one a subject must not
/// read. `None` — an engine-side channel, no user registry — admits every
/// matching channel.
///
/// A request is transient: it never enters the ack/redelivery store (the
/// render stream would otherwise replay `createSurface` on every retry).
/// Only a *secure-variable* request bypasses the resource gate — its fetch gate
/// answered the scope question. A `ui` envelope is a read of the run.
async fn admits(ctx: &DeliveryContext<'_>, e: &Event<Message>) -> bool {
    #[cfg(not(feature = "ui"))]
    let snapshot_request = e.is_req();
    #[cfg(feature = "ui")]
    let snapshot_request = e.is_req() && e.inner().r#type != crate::ui::MESSAGE_TYPE;
    if snapshot_request {
        return true;
    }
    let Some(subject) = ctx.subject else {
        return true;
    };
    let Some(gate) = ctx.runtime.emitter().msg_gate() else {
        return true;
    };
    if !gate(subject, e.inner()).await {
        debug!(chan = %ctx.chan_id, "message withheld by the resource gate");
        return false;
    }
    true
}

/// Deliver a message event to a channel handler. When the channel requires
/// acks and the event is a fresh emission (not a redelivery), it is first
/// stored as a delivery row of this channel — the handler event is then
/// tagged with the new delivery id so the client can ack this exact
/// delivery. Redeliveries already carry their delivery id and pass through
/// untouched. If a required store fails the message is not delivered.
#[cfg(feature = "delivery")]
async fn deliver(ctx: &DeliveryContext<'_>, f: &ActWorkflowMessageHandle, e: Event<Message>) {
    if !is_match(ctx.glob, &e) || !admits(ctx, &e).await {
        return;
    }

    let store = if e.is_req() {
        Ok(None)
    } else {
        store_if(ctx.runtime, ctx.ack, ctx.chan_id, ctx.pattern, &e).await
    };
    match store {
        Ok(Some(delivery_id)) => {
            let mut msg = e.inner().clone();
            msg.delivery_id = Some(delivery_id.clone());
            let event = Event::from_inner(msg);
            f(event).await;
            // delivery succeeded: the channel handler ran to completion —
            // record it explicitly (a handler that acked/closed the row while
            // running is never downgraded). A row left `Created` means it was
            // never successfully handed over (no handler / crash
            // mid-dispatch) and still needs a (re-)dispatch; `Delivered` ones
            // only wait for an ack or the task close.
            if let Err(err) = ctx.runtime.store().mark_delivered(&delivery_id).await {
                error!(error = %err, delivery_id = %delivery_id, "mark delivery succeeded failed");
            }
        }
        Ok(None) => {
            f(e).await;
        }
        Err(err) => {
            error!(error = %err, chan = %ctx.chan_id, "delivery store failed, message dropped")
        }
    }
}

/// The transient arm (`no delivery` feature): a matching, admitted event is
/// handed straight to the handler — nothing is stored, nothing is re-sent.
#[cfg(not(feature = "delivery"))]
async fn deliver(ctx: &DeliveryContext<'_>, f: &ActWorkflowMessageHandle, e: Event<Message>) {
    if !is_match(ctx.glob, &e) || !admits(ctx, &e).await {
        return;
    }
    f(e).await;
}

/// Store the message as a delivery row of one channel when the channel must
/// ack it. The canonical message row is stored once per message id and every
/// channel delivery of the same event gets its own delivery row. Returns
/// `Ok(Some(delivery_id))` when a fresh delivery row was stored, `Ok(None)`
/// when nothing needs storing (non-ack channel, a redelivery that already has
/// its row, or a process whose rows are already gone), `Err` when the store
/// failed.
///
/// The row is written through the process's writer shard
/// ([`Cache::store_delivery`]), not straight into the store: it has to be
/// ordered with the process's task writes, and the close of a finished task is
/// what settles the deliveries of that task. A row created off that order can
/// land after the close — open on a task that is already over — and keep the
/// process's rows alive forever.
#[cfg(feature = "delivery")]
async fn store_if(
    runtime: &Arc<Runtime>,
    ack: bool,
    chan_id: &str,
    pattern: &str,
    message: &Message,
) -> Result<Option<String>> {
    if ack && !chan_id.is_empty() && message.delivery_id.is_none() {
        info!(r#type = message.r#type, pid = %message.pid, tid = %message.tid, mid = %message.mid,  state = %message.state, "delivery stored");

        // each channel delivery gets its own delivery row
        let delivery = message.into_delivery(chan_id, pattern);
        match runtime
            .store_delivery(&message.into_message(), &delivery)
            .await
        {
            // stored: the handler is handed this delivery id to ack
            Ok(true) => Ok(Some(delivery.id)),
            // the process is gone — its rows were swept — so the message is
            // handed over without a delivery row: there is nothing left to
            // ack, and re-creating rows behind the removal would strand them
            Ok(false) => Ok(None),
            Err(err) => {
                error!(error = %err, "channel store failure");
                Err(err)
            }
        }
    } else {
        Ok(None)
    }
}

pub(crate) fn is_match(glob: &GlobSet, e: &Event<Message>) -> bool {
    let (pat_type, pat_state, pat_uses, pat_rn, pat_options) = glob;
    if !pat_type.is_match(&e.r#type)
        || !pat_state.is_match(e.state.as_ref())
        || !pat_uses.is_match(e.uses.as_deref().unwrap_or_default())
        // A message an earlier kernel emitted carries no `rn`: the declared
        // filter reads it as the empty string, so only a `*` (or `""`)
        // pattern keeps it.
        || !pat_rn.is_match(e.inner().rn.as_deref().unwrap_or_default())
    {
        return false;
    }

    let msg_options = e.options();
    for (key, pat) in pat_options {
        let value = msg_options
            .as_ref()
            .and_then(|o| o.get::<String>(key))
            .unwrap_or_default();
        if !pat.is_match(&value) {
            return false;
        }
    }
    true
}

/// The store's channel rows, back into the delivery registry: the
/// durable publisher matches an absent subscriber exactly like a live
/// channel (the message-delivery gate answers its subject's grants), the
/// retry timer keeps the delivery rows it owns, and a re-registration of
/// the same channel key hands the backlog over. A row whose subscriber has
/// not returned within [`crate::store::data::Channel::STALE_AFTER_MILLIS`]
/// is swept instead — a client that never comes back must not accumulate
/// delivery work forever.
#[cfg(feature = "delivery")]
pub(crate) async fn load_channels(runtime: &Arc<Runtime>) {
    let store = runtime.store();
    let channels = store.collection::<crate::store::data::Channel>();
    let rows = match channels.query_all(&crate::query::Query::new()).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "persisted channels failed to load");
            return;
        }
    };
    let now = crate::utils::time::time_millis();
    let mut loaded = 0usize;
    let mut swept = 0usize;
    for row in rows {
        if now.saturating_sub(row.update_time) > crate::store::data::Channel::STALE_AFTER_MILLIS {
            tracing::info!(chan = %row.id, subject = %row.subject, "stale channel swept");
            let _ = channels.delete(&row.id).await;
            swept += 1;
            continue;
        }
        // Rebuild the declared filters the reconnecting client would
        // register — the persisted copy matches the same messages.
        let options: Vars = serde_json::from_str(&row.options).unwrap_or_default();
        let glob = glob_set(&row.r#type, &row.state, &row.uses, &row.rn, &options);
        runtime
            .delivery_targets()
            .register(crate::event::DeliveryTarget {
                chan_id: row.id.clone(),
                // The pattern rides every delivery row the target creates;
                // rebuild it the way a live channel's `ChannelOptions`
                // spells it, so a row written by either side reads the same.
                pattern: crate::ChannelOptions {
                    id: row.id.clone(),
                    ack: row.ack,
                    r#type: row.r#type.clone(),
                    state: row.state.clone(),
                    uses: row.uses.clone(),
                    rn: row.rn.clone(),
                    options,
                }
                .pattern(),
                ack: row.ack,
                subject: Some(row.subject.clone()),
                matches: Arc::new(move |msg: &crate::Message| {
                    is_match(&glob, &crate::Event::from_inner(msg.clone()))
                }),
            });
        loaded += 1;
    }
    if loaded > 0 || swept > 0 {
        tracing::info!(loaded, swept, "persisted channels restored");
    }
}

fn compile_glob(pattern: &str, field: &str) -> globset::GlobMatcher {
    globset::Glob::new(pattern)
        .map(|glob| glob.compile_matcher())
        .unwrap_or_else(|err| {
            warn!(field = field, pattern, error = %err, "invalid channel glob pattern; falling back to wildcard");
            globset::Glob::new("*")
                .expect("fallback glob is valid")
                .compile_matcher()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "ui")]
    use std::sync::atomic::AtomicUsize;
    #[cfg(feature = "delivery")]
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn invalid_glob_falls_back_to_match_all() {
        let matcher = compile_glob("[", "type");
        assert!(matcher.is_match("step"));
        assert!(matcher.is_match(""));
    }

    /// A user registry that knows two subjects and nothing else — enough for
    /// the engine to install the message-delivery gate (`manages_users`),
    /// whose `principal_of` answers `u1`'s `orders:*` resource policy and an
    /// unrestricted principal for `admin`. Any other name is unknown: its
    /// live streams stopped with its grants.
    #[derive(Debug)]
    struct RnGateAcl;

    fn rn_policy(name: &str, patterns: &[&str]) -> crate::Principal {
        crate::Principal::from_policy(&crate::UserPolicy {
            name: name.to_string(),
            enabled: true,
            allow: vec!["@read".to_string()],
            deny: Vec::new(),
            patterns: patterns.iter().map(|p| (*p).to_string()).collect(),
            context: Default::default(),
        })
        .unwrap()
    }

    #[async_trait::async_trait]
    impl crate::AccessControl for RnGateAcl {
        async fn load(&self, _store: Arc<crate::Store>) -> crate::Result<()> {
            Ok(())
        }

        fn enabled(&self) -> bool {
            true
        }

        fn manages_users(&self) -> bool {
            true
        }

        async fn principal_of(&self, subject: &str) -> Option<crate::Principal> {
            match subject {
                "u1" => Some(rn_policy("u1", &["orders:*"])),
                "admin" => Some(rn_policy("admin", &["*"])),
                _ => None,
            }
        }

        fn authenticate(
            &self,
            _token: Option<&str>,
        ) -> std::result::Result<crate::Principal, crate::AclError> {
            Err(crate::AclError::Unauthenticated(
                "the test registry holds no sessions".to_string(),
            ))
        }

        async fn login(
            &self,
            _user: &str,
            _password: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            Err(crate::AclError::Denied(
                "no logins in the test registry".to_string(),
            ))
        }

        async fn refresh(
            &self,
            _refresh_token: &str,
        ) -> std::result::Result<crate::LoginTokens, crate::AclError> {
            Err(crate::AclError::Unauthenticated(
                "no logins in the test registry".to_string(),
            ))
        }

        async fn logout(&self, _token: &str) -> crate::Result<bool> {
            Ok(false)
        }

        async fn set_user(&self, _spec: &crate::UserSpec) -> crate::Result<()> {
            Ok(())
        }

        async fn del_user(&self, _name: &str) -> crate::Result<()> {
            Ok(())
        }

        async fn user_names(&self) -> Vec<String> {
            vec!["u1".to_string(), "admin".to_string()]
        }

        async fn get_user(&self, _name: &str) -> Option<serde_json::Value> {
            None
        }
    }

    /// A subscription channel fed straight from the emitter: the answers are
    /// the gate matrix — delivered when the subject holds the resource (or
    /// the act names it), withheld otherwise, and engine-side channels are
    /// outside the gate altogether.
    async fn subscription_sees(subject: Option<&str>, message: &Message) -> bool {
        let engine = crate::Engine::builder()
            .set_acl(Arc::new(RnGateAcl))
            .start()
            .await
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<Message>();
        let chan = match subject {
            Some(subject) => engine.subscription_channel(subject, &ChannelOptions::default()),
            None => engine.channel(),
        };
        chan.on_message(move |e| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(e.inner().clone());
            }
        });
        engine.runtime().emitter().emit_message(message);

        let seen = rx
            .recv_timeout(Duration::from_millis(1_000))
            .map(|_| true)
            .unwrap_or(false);
        engine.close().await;
        seen
    }

    /// The subject's resource grants decide what its subscription carries:
    /// an owned `rn` delivers, a foreign one and an `rn`-less model do not —
    /// whatever the channel's declared filters say (`*` matches, the policy
    /// does not).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_resource_gate_scopes_a_subscription_to_its_subject() {
        let message = |rn: &str| Message {
            id: "m1".to_string(),
            pid: "p1".to_string(),
            tid: "t1".to_string(),
            mid: "m".to_string(),
            rn: (!rn.is_empty()).then(|| rn.to_string()),
            ..Default::default()
        };

        assert!(
            subscription_sees(Some("u1"), &message("orders:eu")).await,
            "an owned resource delivers"
        );
        assert!(
            !subscription_sees(Some("u1"), &message("billing:eu")).await,
            "a foreign resource is withheld"
        );
        assert!(
            !subscription_sees(Some("u1"), &message("")).await,
            "an rn-less model is withheld from a scoped subject"
        );
    }

    /// The act names its people: an owner or active assignee sees their act's
    /// messages across a resource boundary — the same authority `ui:fetch`
    /// grants — or an assignment could never reach the one who must decide
    /// it.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_act_reaches_its_owner_across_a_resource_boundary() {
        let mut act = Message {
            id: "m1".to_string(),
            pid: "p1".to_string(),
            tid: "t1".to_string(),
            mid: "m".to_string(),
            rn: Some("billing:eu".to_string()),
            ..Default::default()
        };
        act.owner = Some("u1".to_string());
        assert!(
            subscription_sees(Some("u1"), &act).await,
            "the act's owner is delivered its message"
        );

        let mut delegated = act.clone();
        delegated.owner = Some("boss".to_string());
        delegated.assignee = Some("u1".to_string());
        assert!(
            subscription_sees(Some("u1"), &delegated).await,
            "the act's active assignee is delivered the message"
        );
    }

    /// A subject the registry no longer knows owns nothing: the live stream
    /// it opened stops with its grants.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unknown_subjects_stream_is_withheld() {
        let message = Message {
            id: "m1".to_string(),
            pid: "p1".to_string(),
            tid: "t1".to_string(),
            rn: Some("orders:eu".to_string()),
            ..Default::default()
        };
        assert!(
            !subscription_sees(Some("gone"), &message).await,
            "an unknown subject is withheld even for an owned-looking rn"
        );
    }

    /// An engine-side channel is not a caller's read: the gate decides only
    /// subscriptions, so the engine's own subscriptions (packages, plugins,
    /// embedders) keep seeing the stream — and an unrestricted subject does
    /// too.
    #[tokio::test(flavor = "multi_thread")]
    async fn engine_side_channels_stay_outside_the_gate() {
        let message = Message {
            id: "m1".to_string(),
            pid: "p1".to_string(),
            tid: "t1".to_string(),
            rn: Some("billing:eu".to_string()),
            ..Default::default()
        };
        assert!(
            subscription_sees(None, &message).await,
            "an unmarked channel is an engine-side read"
        );
        assert!(
            subscription_sees(Some("admin"), &message).await,
            "an unrestricted subject sees every resource"
        );
    }

    /// A caller's subscription survives the process: the row written at
    /// registration is what a restarted engine loads back into the delivery
    /// registry — the absent subscriber keeps its coverage, with the subject
    /// the delivery gate answers it by.
    #[cfg(feature = "delivery")]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_subscription_is_persisted_and_restored_on_restart() {
        let kv: Arc<dyn crate::store::KvStore> = Arc::new(crate::store::KvMemoryStore::new());
        let engine = crate::Engine::builder()
            .set_store(kv.clone())
            .start()
            .await
            .unwrap();
        let chan_id = ChannelOptions::subscription_id("u1", "c1");
        engine
            .subscription_channel(
                "u1",
                &ChannelOptions {
                    id: chan_id.clone(),
                    ack: true,
                    ..Default::default()
                },
            )
            .on_message(|_| async {});
        // the store write rides its own task: wait until the row exists
        let rows = engine
            .runtime()
            .store()
            .collection::<crate::store::data::Channel>();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if rows.find(&chan_id).await.unwrap().is_some() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the subscription row never landed"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        engine.close().await;

        // the restarted engine restores the subscription as an absent
        // subscriber: the durable publisher covers it, naming the subject
        // whose grants the delivery gate answers per message
        let reloaded = crate::Engine::builder()
            .set_store(kv)
            .start()
            .await
            .unwrap();
        let matched = reloaded
            .runtime()
            .delivery_targets()
            .matching(&crate::Message::default());
        assert!(
            matched
                .iter()
                .any(|t| t.chan_id == chan_id && t.subject.as_deref() == Some("u1")),
            "the restored subscription must cover its channel: {:?}",
            matched
                .iter()
                .map(|t| (t.chan_id.clone(), t.subject.clone()))
                .collect::<Vec<_>>()
        );
        reloaded.close().await;
    }

    #[cfg(feature = "delivery")]
    fn glob_all() -> GlobSet {
        (
            compile_glob("*", "type"),
            compile_glob("*", "state"),
            compile_glob("*", "uses"),
            compile_glob("*", "rn"),
            Vec::new(),
        )
    }

    /// A message whose process has no rows left needs no delivery row: there
    /// is nothing left to ack, and the channel is handed the message anyway.
    #[cfg(feature = "delivery")]
    #[tokio::test]
    async fn an_ack_delivery_of_a_gone_process_stores_nothing() {
        let engine = crate::Engine::builder().start().await.unwrap();
        let runtime = engine.runtime();
        let msg = Message {
            id: "m1".to_string(),
            pid: "never-existed".to_string(),
            tid: "t1".to_string(),
            ..Default::default()
        };
        let stored = store_if(&runtime, true, "chan", "{}", &msg).await.unwrap();
        assert_eq!(stored, None);
    }

    /// A store failure drops the message instead of handing the handler an
    /// event that cannot be acked.
    #[cfg(feature = "delivery")]
    #[tokio::test]
    async fn a_store_failure_drops_the_message_before_the_handler() {
        let engine = crate::Engine::builder().start().await.unwrap();
        let runtime = engine.runtime();
        // Closing the runtime stops the write-behind queue, so storing the
        // delivery fails.
        runtime.close().await;

        let called = Arc::new(AtomicBool::new(false));
        let flag = called.clone();
        let handle: ActWorkflowMessageHandle = Arc::new(move |_| {
            let flag = flag.clone();
            Box::pin(async move {
                flag.store(true, Ordering::SeqCst);
            })
        });
        let msg = Message {
            id: "m1".to_string(),
            pid: "p1".to_string(),
            ..Default::default()
        };
        let ctx = DeliveryContext {
            glob: &glob_all(),
            runtime: &runtime,
            ack: true,
            chan_id: "chan",
            pattern: "{}",
            subject: None,
        };
        deliver(&ctx, &handle, Event::from_inner(msg)).await;
        assert!(
            !called.load(Ordering::SeqCst),
            "an unstored delivery must not reach the handler"
        );
    }

    /// The type matches but the state does not, and the state matches but the
    /// uses does not: either mismatch drops the event before the handler.
    #[test]
    fn is_match_rejects_by_state_and_by_uses() {
        let event = Event::from_inner(Message::default());

        let by_state = (
            compile_glob("*", "type"),
            compile_glob("completed", "state"),
            compile_glob("*", "uses"),
            compile_glob("*", "rn"),
            Vec::new(),
        );
        assert!(!is_match(&by_state, &event));

        let by_uses = (
            compile_glob("*", "type"),
            compile_glob("*", "state"),
            compile_glob("pkg.act", "uses"),
            compile_glob("*", "rn"),
            Vec::new(),
        );
        assert!(!is_match(&by_uses, &event));
    }

    /// The declared `rn` filter narrows the subscription by the message's
    /// resource: an owned-but-undeclared resource drops, a matching one
    /// keeps — and a message without an `rn` (an old record) only passes a
    /// catch-all pattern.
    #[test]
    fn is_match_rejects_and_keeps_by_the_declared_rn() {
        let owned = Event::from_inner(Message {
            rn: Some("orders:eu".to_string()),
            ..Default::default()
        });
        let rnless = Event::from_inner(Message::default());

        let any_rn = (
            compile_glob("*", "type"),
            compile_glob("*", "state"),
            compile_glob("*", "uses"),
            compile_glob("*", "rn"),
            Vec::new(),
        );
        assert!(is_match(&any_rn, &owned));
        assert!(is_match(&any_rn, &rnless), "a catch-all keeps rn-less rows");

        let declared = (
            compile_glob("*", "type"),
            compile_glob("*", "state"),
            compile_glob("*", "uses"),
            compile_glob("orders:*", "rn"),
            Vec::new(),
        );
        assert!(is_match(&declared, &owned));
        assert!(
            !is_match(&declared, &rnless),
            "a declared rn filter drops rn-less messages"
        );

        let foreign = (
            compile_glob("*", "type"),
            compile_glob("*", "state"),
            compile_glob("*", "uses"),
            compile_glob("billing:*", "rn"),
            Vec::new(),
        );
        assert!(!is_match(&foreign, &owned));
    }

    /// The assignment projection in `inputs.options` is what the existing
    /// channel globs match: `options.owner` selects the owner's channel.
    #[test]
    fn an_assignment_owner_option_matches_the_channel_glob() {
        let message = Message {
            inputs: Vars::new().with(
                "options",
                Vars::new().with("owner", "alice").with("assignee", "alice"),
            ),
            ..Default::default()
        };
        let event = Event::from_inner(message);

        let owner = (
            compile_glob("*", "type"),
            compile_glob("*", "state"),
            compile_glob("*", "uses"),
            compile_glob("*", "rn"),
            vec![("owner".to_string(), compile_glob("alice", "owner"))],
        );
        assert!(is_match(&owner, &event));

        let other = (
            compile_glob("*", "type"),
            compile_glob("*", "state"),
            compile_glob("*", "uses"),
            compile_glob("*", "rn"),
            vec![("owner".to_string(), compile_glob("bob", "owner"))],
        );
        assert!(!is_match(&other, &event));
    }

    /// A delivery is stored only for a non-empty channel id on a message that
    /// has no delivery row yet; a redelivery and an unnamed channel are
    /// handed over without storing.
    #[cfg(feature = "delivery")]
    #[tokio::test]
    async fn store_if_skips_an_unnamed_channel_and_a_redelivery() {
        let engine = crate::Engine::builder().start().await.unwrap();
        let runtime = engine.runtime();
        let msg = Message {
            id: "m1".to_string(),
            pid: "never-existed".to_string(),
            ..Default::default()
        };

        // No channel id: nothing to name the delivery after.
        assert_eq!(
            store_if(&runtime, true, "", "{}", &msg).await.unwrap(),
            None
        );

        // Already has a delivery: a redelivery does not create a second row.
        let redelivery = Message {
            delivery_id: Some("existing".to_string()),
            ..msg
        };
        assert_eq!(
            store_if(&runtime, true, "chan", "{}", &redelivery)
                .await
                .unwrap(),
            None
        );
    }

    /// Without an ack requirement nothing is stored and the handler receives
    /// the event unchanged.
    #[cfg(feature = "delivery")]
    #[tokio::test]
    async fn a_broadcast_channel_hands_the_event_straight_over() {
        let engine = crate::Engine::builder().start().await.unwrap();
        let runtime = engine.runtime();
        let seen = Arc::new(parking_lot::Mutex::new(false));
        let sink = seen.clone();
        let handle: ActWorkflowMessageHandle = Arc::new(move |e| {
            let sink = sink.clone();
            Box::pin(async move {
                assert!(e.delivery_id.is_none());
                *sink.lock() = true;
            })
        });
        let ctx = DeliveryContext {
            glob: &glob_all(),
            runtime: &runtime,
            ack: false,
            chan_id: "chan",
            pattern: "{}",
            subject: None,
        };
        deliver(&ctx, &handle, Event::from_inner(Message::default())).await;
        assert!(*seen.lock());
    }

    /// A secure-variable request is authorized by its fetch-request gate, not the
    /// workflow resource gate: it names a scope rather than a run resource,
    /// so the resource gate must not withhold it, and an ack channel must
    /// not store it for redelivery. The `ui` envelope stream is *not*
    /// exempt: it carries the act's `rn` and is gated like any workflow
    /// message, so a denied subject never sees a render.
    /// The ui envelope stream rides the request path but is still a read
    /// of the act's resource: the denied subject is withheld.
    #[cfg(feature = "ui")]
    #[cfg(feature = "delivery")]
    #[tokio::test]
    async fn requests_bypass_the_resource_gate_but_ui_envelopes_do_not() {
        let engine = crate::Engine::builder().start().await.unwrap();
        let runtime = engine.runtime();
        runtime
            .emitter()
            .set_msg_gate(Some(Arc::new(|_subject: &str, _msg: &Message| {
                Box::pin(async { false }) as Pin<Box<dyn Future<Output = bool> + Send + '_>>
            })));

        let seen = Arc::new(AtomicUsize::new(0));
        let sink = seen.clone();
        let handle: ActWorkflowMessageHandle = Arc::new(move |e| {
            let sink = sink.clone();
            Box::pin(async move {
                assert!(
                    e.delivery_id.is_none(),
                    "a request must not acquire a delivery row"
                );
                sink.fetch_add(1, Ordering::SeqCst);
            })
        });
        let ctx = DeliveryContext {
            glob: &glob_all(),
            runtime: &runtime,
            ack: true,
            chan_id: "u1/c1",
            pattern: "{}",
            subject: Some("u1"),
        };

        // a workflow event is withheld by the resource gate
        let workflow = Message {
            id: "w1".to_string(),
            pid: "p1".to_string(),
            ..Default::default()
        };
        deliver(&ctx, &handle, Event::from_inner(workflow)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 0);

        // a secure-variable request is handed over, unstored
        let request = Message {
            id: "r1".to_string(),
            pid: "p1".to_string(),
            ..Default::default()
        };
        deliver(&ctx, &handle, Event::from_req(request)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        assert!(
            runtime
                .store()
                .messages()
                .find("r1")
                .await
                .unwrap()
                .is_none(),
            "a request must not be written to the message store"
        );

        // the ui envelope stream rides the request path but is still a read
        // of the act's resource: the denied subject is withheld
        let render = Message {
            id: "ui1".to_string(),
            r#type: crate::ui::MESSAGE_TYPE.to_string(),
            pid: "p1".to_string(),
            rn: Some("orders:eu".to_string()),
            owner: Some("bob".to_string()),
            ..Default::default()
        };
        deliver(&ctx, &handle, Event::from_req(render)).await;
        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "a ui envelope must pass the resource gate"
        );
    }
}
