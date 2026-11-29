use serde::{Deserialize, Serialize};

use crate::store::{DbCollectionIden, StoreIden};

/// A caller's subscription, persisted: the transport stream that opened it
/// dies with its connection (and with the process), but the subscription
/// itself must not — the durable publisher keeps creating the channel's
/// delivery rows while the subscriber is absent, and a re-registration of
/// the same channel key (`{subject}/{client_id}`) hands the backlog over.
/// Rows the caller never resumes are swept by the stale pass (see
/// [`Channel::STALE_AFTER_MILLIS`]).
#[derive(Default, Deserialize, Serialize, Debug, Clone)]
pub struct Channel {
    /// The channel key `{subject}/{client_id}` — the collection's id, the
    /// same key the emitter registers a live handler under.
    pub id: String,

    /// The principal the transport authenticated when the subscription was
    /// opened: the message-delivery gate answers this subject's grants.
    pub subject: String,

    /// The declared filters the channel was built with — re-registered
    /// verbatim by the reconnecting client; the persisted copy is what the
    /// publisher matches an absent subscriber against.
    pub r#type: String,
    pub state: String,
    pub uses: String,
    pub rn: String,
    /// The custom option globs, as their json map.
    pub options: String,

    /// Whether the channel required acks (delivery rows) at all.
    pub ack: bool,

    /// Registered/unregistered bookkeeping: `update_time` moves on every
    /// registration, and the stale pass sweeps rows whose subscriber has
    /// not come back within [`Channel::STALE_AFTER_MILLIS`].
    pub create_time: i64,
    pub update_time: i64,
    pub timestamp: i64,

    pub v: i32,
}

impl Channel {
    /// How long an unresumed subscription is kept. Long: the subscription is
    /// the caller's intent, and a client may be offline for a release
    /// cycle — but not forever, or every abandoned client id accumulates
    /// delivery work forever.
    pub const STALE_AFTER_MILLIS: i64 = 30 * 24 * 3600 * 1000;
}

impl DbCollectionIden for Channel {
    fn iden() -> String {
        StoreIden::Channels.as_ref().to_string()
    }

    fn indexed_fields() -> &'static [&'static str] {
        &["timestamp", "update_time", "subject"]
    }

    fn ordered_index_fields() -> &'static [&'static str] {
        &["timestamp", "update_time"]
    }

    fn version() -> i32 {
        1
    }
}
