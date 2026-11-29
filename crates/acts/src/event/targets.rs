//! The ack-channel registry the durable message publisher consults.
//!
//! A delivery row is one channel's responsibility for a message. Creating it
//! after the outbox record was confirmed left a crash window in which the
//! canonical message existed but no delivery did, so no retry could ever find
//! it. The publisher therefore asks this registry, before the outbox
//! confirmation, which registered ack channels match the message and writes
//! their deterministic delivery rows first.
//!
//! An entry means the channel owns deliveries — not that a handler is
//! attached. A caller's subscription keeps its entry while the stream is
//! gone (a disconnect, a restart — the store's `channels` rows are loaded
//! back at start), so rows created for an absent subscriber survive and are
//! re-sent by the retry timer when the same channel key registers again;
//! only an explicit `msg:unsub` removes the entry. An engine-side channel has
//! no absence coverage — whoever registered it removes it.

use crate::Message;
use std::collections::HashMap;
use std::sync::Arc;

/// One registered channel's message filter.
#[derive(Clone)]
pub(crate) struct DeliveryTarget {
    pub(crate) chan_id: String,
    pub(crate) pattern: String,
    pub(crate) ack: bool,
    /// The subscribing principal's subject (`None` — an engine-side
    /// channel): the durable publisher answers the message-delivery gate
    /// with it before it creates the channel's delivery row.
    pub(crate) subject: Option<String>,
    pub(crate) matches: Arc<dyn Fn(&Message) -> bool + Send + Sync>,
}

/// The channels currently known on the engine, keyed by channel id (the
/// same key the emitter uses, so a re-subscription replaces its target).
/// The map outlives attached handlers on purpose: see the module doc.
#[derive(Default)]
pub(crate) struct DeliveryTargets {
    targets: parking_lot::RwLock<HashMap<String, DeliveryTarget>>,
}

impl DeliveryTargets {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn register(&self, target: DeliveryTarget) {
        self.targets.write().insert(target.chan_id.clone(), target);
    }

    pub(crate) fn unregister(&self, chan_id: &str) {
        self.targets.write().remove(chan_id);
    }

    /// Every ack-requiring channel whose filter matches `message`, in channel
    /// id order. Non-ack channels still receive the online notification; they
    /// have no delivery row to create.
    pub(crate) fn matching(&self, message: &Message) -> Vec<DeliveryTarget> {
        let mut targets: Vec<_> = self
            .targets
            .read()
            .values()
            .filter(|target| target.ack && (target.matches)(message))
            .cloned()
            .collect();
        targets.sort_by(|left, right| left.chan_id.cmp(&right.chan_id));
        targets
    }

    pub(crate) fn clear(&self) {
        self.targets.write().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MessageState, Vars};

    fn message(id: &str) -> Message {
        Message {
            id: id.to_string(),
            state: MessageState::Created,
            r#type: "step".into(),
            pid: "p1".into(),
            tid: "t1".into(),
            inputs: Vars::new(),
            outputs: Vars::new(),
            ..Message::default()
        }
    }

    fn target(id: &str, ack: bool, matching: bool) -> DeliveryTarget {
        DeliveryTarget {
            chan_id: id.to_string(),
            pattern: "{}".into(),
            ack,
            subject: None,
            matches: Arc::new(move |_| matching),
        }
    }

    #[test]
    fn matching_filters_ack_and_sorts_by_channel() {
        let targets = DeliveryTargets::new();
        targets.register(target("b", true, true));
        targets.register(target("a", true, true));
        targets.register(target("c", false, true));
        targets.register(target("d", true, false));

        let matched = targets.matching(&message("m1"));
        assert_eq!(
            matched
                .iter()
                .map(|target| target.chan_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    /// The registry does not know whether a handler is attached: a target
    /// registered once keeps matching (that is how an absent subscriber keeps
    /// its delivery coverage), and only an explicit unregister removes it.
    #[test]
    fn a_registered_target_keeps_matching_until_unregistered() {
        let targets = DeliveryTargets::new();
        targets.register(target("away", true, true));

        assert_eq!(targets.matching(&message("m1")).len(), 1);
        assert_eq!(targets.matching(&message("m2")).len(), 1);

        targets.unregister("away");
        assert!(targets.matching(&message("m3")).is_empty());
    }

    #[test]
    fn registration_replaces_and_unregister_removes() {
        let targets = DeliveryTargets::new();
        targets.register(target("a", true, false));
        targets.register(target("a", true, true));
        assert_eq!(targets.matching(&message("m1")).len(), 1);

        targets.unregister("a");
        assert!(targets.matching(&message("m1")).is_empty());
    }
}
