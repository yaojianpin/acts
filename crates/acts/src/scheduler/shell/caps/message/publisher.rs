//! The durable half of outbox delivery: make the canonical message and the
//! registered ack channels' delivery rows exist before the outbox record may
//! be confirmed `Delivered`.
//!
//! The online emitter notification is a latency optimization on top of this.
//! Once this module returns a [`DurableMessageReceipt`], a crash at any later
//! instruction still leaves the message addressable, its content hash
//! checkable, and every ack channel's delivery responsibility recoverable by
//! the retry timer.

#[cfg(feature = "delivery")]
use crate::event::{DeliveryTargets, Emitter};
#[cfg(feature = "delivery")]
use crate::scheduler::core::outbox::records::DurableMessageReceipt;
#[cfg(feature = "delivery")]
use crate::store::writebehind::StoreWriter;
use crate::{Message, Result, scheduler::core::outbox::records::OutboxReceipt, store::Store};
use std::sync::Arc;

/// Why a durable handover did not complete.
#[derive(Debug)]
pub(crate) enum PublishError {
    /// The next layer could not be reached (store/writer failure). No external
    /// effect exists, so the record may safely be retried.
    Store(crate::ActError),
    /// The ids are already bound to different content, or a derived row is
    /// inconsistent. Retrying cannot repair it; the record is quarantined.
    /// (`delivery` feature: only the durable-row path can produce it.)
    #[cfg(feature = "delivery")]
    Corrupt(String),
}

impl From<crate::ActError> for PublishError {
    fn from(error: crate::ActError) -> Self {
        Self::Store(error)
    }
}

/// Writes one message's durable facts and reports their addressable receipt.
pub(crate) struct DurableMessagePublisher {
    store: Arc<Store>,
    /// The write-behind queue the delivery rows ride (`delivery` feature).
    #[cfg(feature = "delivery")]
    writer: StoreWriter,
    #[cfg(feature = "delivery")]
    targets: Arc<DeliveryTargets>,
    /// The emitter, for the message-delivery gate (see
    /// [`crate::event::MsgGate`]): a delivery row is a responsibility to
    /// hand the message over, so one is only created for a channel whose
    /// subject may see the message. (`delivery` feature.)
    #[cfg(feature = "delivery")]
    emitter: Arc<Emitter>,
}

impl DurableMessagePublisher {
    #[cfg(feature = "delivery")]
    pub(crate) fn new(
        store: Arc<Store>,
        writer: StoreWriter,
        targets: Arc<DeliveryTargets>,
        emitter: Arc<Emitter>,
    ) -> Self {
        Self {
            store,
            writer,
            targets,
            emitter,
        }
    }

    /// The no-`delivery` build: the serving transport still hydrates the
    /// message window from the durable task row, but no message or delivery
    /// row exists to write.
    #[cfg(not(feature = "delivery"))]
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    /// Persist `message` and every matching ack channel's delivery row.
    ///
    /// The message's window is taken from the durable task row, not from any
    /// forwarder-local observation: a restart cannot reset a run's start, and
    /// a terminal message after a restart carries the same duration it would
    /// have carried before one. The passed message is updated in place so the
    /// online notification carries exactly the stored facts.
    pub(crate) async fn publish(
        &self,
        message: &mut Message,
    ) -> std::result::Result<OutboxReceipt, PublishError> {
        self.hydrate_timing(message).await?;
        #[cfg(feature = "delivery")]
        let row = message.clone().into_message();
        #[cfg(feature = "delivery")]
        let mut delivery_ids = {
            let targets = self.targets.matching(message);
            let gate = self.emitter.msg_gate();
            let mut delivery_ids = Vec::with_capacity(targets.len());
            for target in targets {
                // The delivery row is the channel's responsibility to hand the
                // message over: a channel whose subject does not own the
                // message's resource gets no row, so the retry timer never
                // re-sends a message a subject must not read. A channel without
                // a subject is an engine-side channel — the online dispatch's
                // rule admits it (and `None` — no user registry — admits every
                // matching channel).
                if let Some(subject) = &target.subject
                    && let Some(gate) = &gate
                    && !gate(subject, message).await
                {
                    continue;
                }
                let delivery = message.into_delivery(&target.chan_id, &target.pattern);
                match crate::store::writebehind::store_delivery(&self.writer, &row, &delivery).await
                {
                    Ok(true) => delivery_ids.push(delivery.id),
                    // The process's rows were already swept: there is no owner
                    // left for a delivery responsibility. The canonical row is
                    // still stored below, so the receipt remains addressable.
                    Ok(false) => {}
                    Err(error) => return Err(PublishError::Store(error)),
                }
            }
            if delivery_ids.is_empty() {
                self.store.store_canonical_message(&row).await?;
            }
            delivery_ids
        };
        // Without the `delivery` feature no row is written: the receipt
        // reports the empty delivery set and the online notification stays the
        // only handover.
        #[cfg(not(feature = "delivery"))]
        return Ok(OutboxReceipt::legacy("message"));
        #[cfg(feature = "delivery")]
        {
            delivery_ids.sort_unstable();
            let delivery_hash = delivery_hash(&delivery_ids);
            let receipt = DurableMessageReceipt {
                message_id: row.id.clone(),
                payload_hash: row.content_hash(),
                delivery_count: u32::try_from(delivery_ids.len()).unwrap_or(u32::MAX),
                delivery_hash,
            };
            if !receipt.validate() {
                return Err(PublishError::Corrupt(
                    "durable message receipt exceeds its bounds".into(),
                ));
            }
            Ok(OutboxReceipt::durable(receipt))
        }
    }

    /// Fill the message's wall-clock window from the task row the projection
    /// already made durable. A message whose row is not there yet (a direct
    /// embedder emission, or a projection repaired later) falls back to the
    /// payload timestamp: it stays non-negative and deterministic across
    /// retries instead of becoming "now".
    async fn hydrate_timing(&self, message: &mut Message) -> Result<()> {
        let Some(task) = self
            .store
            .tasks()
            .find(&crate::utils::Id::new(&message.pid, &message.tid).id())
            .await?
        else {
            let fallback = message.timestamp.max(1);
            message.start_time = message.start_time.max(fallback);
            if message.state.is_completed() {
                message.end_time = message.end_time.max(message.start_time);
            }
            return Ok(());
        };
        let start = if task.start_time > 0 {
            task.start_time
        } else {
            message.timestamp.max(1)
        };
        message.start_time = start;
        if message.state.is_completed() {
            let end = if task.end_time > 0 {
                task.end_time
            } else {
                start
            };
            message.end_time = end.max(start);
        } else {
            message.end_time = 0;
        }
        Ok(())
    }
}

#[cfg(feature = "delivery")]
fn delivery_hash(ids: &[String]) -> u64 {
    let mut bytes = Vec::new();
    for id in ids {
        bytes.extend_from_slice(id.as_bytes());
        bytes.push(0);
    }
    xxhash_rust::xxh3::xxh3_64(&bytes)
}

#[cfg(all(test, feature = "delivery"))]
mod tests {
    use super::*;
    use crate::{MessageState, Vars, event::DeliveryTarget, store::MemoryStore};

    fn message(id: &str) -> Message {
        Message {
            id: id.to_string(),
            tid: "t1".into(),
            pid: "p1".into(),
            nid: "s1".into(),
            mid: "m1".into(),
            r#type: "step".into(),
            state: MessageState::Created,
            inputs: Vars::new(),
            outputs: Vars::new(),
            timestamp: 10,
            ..Message::default()
        }
    }

    fn publisher(
        targets: Arc<DeliveryTargets>,
        emitter: Arc<Emitter>,
    ) -> (DurableMessagePublisher, Arc<Store>, StoreWriter) {
        let store = Arc::new(Store::new(Arc::new(MemoryStore::new())));
        let router = Arc::new(crate::utils::LaneRouter::new(1));
        let writer = StoreWriter::spawn(store.clone(), 1, 8, router);
        (
            DurableMessagePublisher::new(store.clone(), writer.clone(), targets, emitter),
            store,
            writer,
        )
    }

    /// The same helper with an ungated emitter: the delivery paths admit
    /// every matching channel when no registry manages users.
    fn ungated_publisher(
        targets: Arc<DeliveryTargets>,
    ) -> (DurableMessagePublisher, Arc<Store>, StoreWriter) {
        publisher(targets, Arc::new(Emitter::new()))
    }

    /// A delivery row is only created for a live process; the publisher's
    /// tests that expect rows therefore seed the process row the projection
    /// would have written.
    async fn live_proc(store: &Store) {
        let now = crate::utils::time::time_millis();
        store
            .procs()
            .create(&crate::data::Proc {
                id: "p1".into(),
                state: "running".into(),
                mid: "m1".into(),
                name: "p1".into(),
                start_time: now,
                end_time: 0,
                timestamp: now,
                model: "{}".into(),
                env: "{}".into(),
                err: None,
                removable: false,
                source_revision: String::new(),
                v: 0,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn publish_is_idempotent_and_reports_the_stored_content() {
        let targets = Arc::new(DeliveryTargets::new());
        let (publisher, store, writer) = ungated_publisher(targets);
        let mut first = message("m1");
        let receipt = publisher.publish(&mut first).await.unwrap();
        let OutboxReceipt::DurableMessage(receipt) = receipt else {
            panic!("a durable handover must produce a durable receipt");
        };
        let stored = store.messages().find("m1").await.unwrap().unwrap();
        assert_eq!(receipt.payload_hash, stored.content_hash());
        assert_eq!(receipt.delivery_count, 0);

        let before = store.messages().find("m1").await.unwrap().unwrap();
        let mut again = message("m1");
        let second = publisher.publish(&mut again).await.unwrap();
        assert_eq!(second, OutboxReceipt::durable(receipt));
        assert_eq!(
            store
                .messages()
                .find("m1")
                .await
                .unwrap()
                .unwrap()
                .content_hash(),
            before.content_hash()
        );
        writer.close().await;
    }

    #[tokio::test]
    async fn publish_creates_one_deterministic_delivery_per_matching_ack_channel() {
        let targets = Arc::new(DeliveryTargets::new());
        targets.register(DeliveryTarget {
            chan_id: "alice/c1".into(),
            pattern: "{}".into(),
            ack: true,
            subject: None,
            matches: Arc::new(|_| true),
        });
        targets.register(DeliveryTarget {
            chan_id: "bob/c2".into(),
            pattern: "{}".into(),
            ack: true,
            subject: None,
            matches: Arc::new(|_| true),
        });
        targets.register(DeliveryTarget {
            chan_id: "bob/nonack".into(),
            pattern: "{}".into(),
            ack: false,
            subject: None,
            matches: Arc::new(|_| true),
        });
        let (publisher, store, writer) = ungated_publisher(targets);
        live_proc(&store).await;
        let mut msg = message("m1");
        let OutboxReceipt::DurableMessage(receipt) = publisher.publish(&mut msg).await.unwrap()
        else {
            panic!("durable");
        };
        assert_eq!(receipt.delivery_count, 2);
        let expected_a = msg.into_delivery("alice/c1", "{}").id;
        let expected_b = msg.into_delivery("bob/c2", "{}").id;
        assert_eq!(
            store
                .deliveries()
                .find(&expected_a)
                .await
                .unwrap()
                .unwrap()
                .status,
            crate::data::DeliveryStatus::Created
        );
        assert_eq!(
            store
                .deliveries()
                .find(&expected_b)
                .await
                .unwrap()
                .unwrap()
                .status,
            crate::data::DeliveryStatus::Created
        );

        let mut again = message("m1");
        let OutboxReceipt::DurableMessage(second) = publisher.publish(&mut again).await.unwrap()
        else {
            panic!("durable");
        };
        assert_eq!(second, receipt, "a retry must converge on the same rows");
        writer.close().await;
    }

    /// A delivery row is the channel's responsibility to hand the message
    /// over: the gate answers the subject's resource grants before the row
    /// exists, so the retry timer never resurrects a message a subject must
    /// not read — and an act's own owner keeps their row across a resource
    /// boundary, exactly like the online dispatch.
    #[tokio::test]
    async fn the_gate_scopes_delivery_rows_to_the_subjects_resource() {
        let targets = Arc::new(DeliveryTargets::new());
        targets.register(DeliveryTarget {
            chan_id: "u1/c1".into(),
            pattern: "{}".into(),
            ack: true,
            subject: Some("u1".into()),
            matches: Arc::new(|_| true),
        });
        // the gate a user registry installs: the subject's `rn` grants, with
        // the act-named owner exempt (see the engine's wiring)
        let emitter = Arc::new(Emitter::new());
        emitter.set_msg_gate(Some(Arc::new(|subject: &str, msg: &Message| {
            Box::pin(async move {
                msg.owner.as_deref() == Some(subject)
                    || msg.rn.as_deref().unwrap_or("") == "orders:eu"
            })
        })));
        let (publisher, store, writer) = publisher(targets, emitter);
        live_proc(&store).await;

        let mut foreign = message("m1");
        foreign.rn = Some("billing:eu".to_string());
        let OutboxReceipt::DurableMessage(receipt) = publisher.publish(&mut foreign).await.unwrap()
        else {
            panic!("durable");
        };
        assert_eq!(
            receipt.delivery_count, 0,
            "a foreign resource creates no delivery row for the scoped subject"
        );
        assert!(
            store
                .deliveries()
                .find(&foreign.into_delivery("u1/c1", "{}").id)
                .await
                .unwrap()
                .is_none(),
            "the withheld delivery must not exist"
        );

        let mut owned = message("m2");
        owned.rn = Some("orders:eu".to_string());
        let OutboxReceipt::DurableMessage(receipt) = publisher.publish(&mut owned).await.unwrap()
        else {
            panic!("durable");
        };
        assert_eq!(receipt.delivery_count, 1);
        assert!(
            store
                .deliveries()
                .find(&owned.into_delivery("u1/c1", "{}").id)
                .await
                .unwrap()
                .is_some(),
            "an owned resource's delivery row exists"
        );
        writer.close().await;
    }

    #[tokio::test]
    async fn publish_rejects_same_id_different_content() {
        let targets = Arc::new(DeliveryTargets::new());
        let (publisher, _store, writer) = ungated_publisher(targets);
        let mut first = message("m1");
        publisher.publish(&mut first).await.unwrap();
        let mut different = message("m1");
        different.outputs.set("n", 1);
        let error = publisher.publish(&mut different).await.unwrap_err();
        assert!(matches!(error, PublishError::Store(_)), "{error:?}");
        writer.close().await;
    }

    #[tokio::test]
    async fn publish_uses_the_durable_task_window() {
        let store = Arc::new(Store::new(Arc::new(MemoryStore::new())));
        let task = crate::data::Task {
            id: "p1t1".into(),
            pid: "p1".into(),
            tid: "t1".into(),
            node_data: String::new(),
            kind: String::new(),
            prev: None,
            next: Vec::new(),
            parent: None,
            name: String::new(),
            state: "running".into(),
            err: None,
            start_time: 42,
            end_time: 0,
            timestamp: 0,
            source_revision: String::new(),
            v: 0,
        };
        store.tasks().create(&task).await.unwrap();
        let writer = StoreWriter::spawn(
            store.clone(),
            1,
            8,
            Arc::new(crate::utils::LaneRouter::new(1)),
        );
        let publisher = DurableMessagePublisher::new(
            store.clone(),
            writer.clone(),
            Arc::new(DeliveryTargets::new()),
            Arc::new(crate::event::Emitter::new()),
        );
        let mut msg = message("m1");
        publisher.publish(&mut msg).await.unwrap();
        assert_eq!(msg.start_time, 42);
        writer.close().await;
    }

    #[tokio::test]
    async fn concurrent_publishers_converge_on_one_row() {
        let targets = Arc::new(DeliveryTargets::new());
        targets.register(DeliveryTarget {
            chan_id: "alice/c1".into(),
            pattern: "{}".into(),
            ack: true,
            subject: None,
            matches: Arc::new(|_| true),
        });
        let (publisher, store, writer) = ungated_publisher(targets);
        live_proc(&store).await;
        let publisher = Arc::new(publisher);
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let publisher = publisher.clone();
            tasks.push(tokio::spawn(async move {
                let mut msg = message("m1");
                publisher.publish(&mut msg).await.unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        let q = crate::query::Query::new().filter(
            crate::query::Filter::and().expr(crate::query::Expr::eq("msg_id", "m1".to_string())),
        );
        assert_eq!(store.deliveries().query(&q).await.unwrap().rows.len(), 1);
        writer.close().await;
    }
}
