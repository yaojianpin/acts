use core::fmt;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use serde_repr::{Deserialize_repr, Serialize_repr};

use crate::{
    MessageState,
    store::{DbCollectionIden, StoreIden},
};

/// Lifecycle of ONE delivery of a message to one channel — distinct from the
/// message's own state ([`MessageState`](crate::MessageState)), which comes
/// from the task: a message is done when it has no deliveries (own state is
/// terminal) or when every one of its deliveries reached its final state.
///
/// ```text
/// Created ──► Delivered ──► Acked ──► Completed   (final: engine closes)
///    │            │            │            ▲
///    └────────────┴────────────┴────────────┘   (task/message close marks
///                                                 every engine-owned state)
///    (any) ───────► Error      (retries exhausted — manual resend/clear)
/// ```
///
/// The task/message close never marks an `Error` row `Completed`: a failed
/// delivery stays open for manual resend/clear.
///
/// `Acked` is only an intermediate state (the client confirmed receipt); the
/// final state is `Completed` — the engine closed the delivery because the
/// task/message finished. A process is deleted only after it is finished and
/// every delivery is `Completed` (or it has no delivery rows): `Error` rows
/// keep it alive for manual handling.
#[derive(Default, Debug, Copy, PartialEq, Clone, Serialize_repr, Deserialize_repr)]
#[repr(i8)]
pub enum DeliveryStatus {
    #[default]
    Created = 0,
    Acked = 1,
    Completed = 2,
    Error = 3,
    /// Delivered = 4: the delivery row was handed to the channel's handler
    /// and the handler ran to completion — the delivery succeeded. Distinct
    /// from `Created` (row stored but not yet successfully handed over, e.g.
    /// no handler is registered or the engine crashed mid-dispatch): a
    /// `Delivered` delivery only needs an ack (or the task close) to finish,
    /// a `Created` one still needs to be (re-)dispatched.
    Delivered = 4,
    /// Superseded = 5: the delivery of an earlier assignment of the same act.
    /// A transfer gives the act a new owner, so the previous owner's message
    /// is history — it can be neither acked into a decision nor retired as a
    /// completed delivery. Like `Completed` it is final and settled.
    Superseded = 5,
}

/// Canonical emitted message — one row per message id. It records the message
/// event once (payload + workflow context); delivery state lives in the
/// separated [`Delivery`](super::Delivery) rows, one per (message × channel).
#[derive(Default, Deserialize, Serialize, Debug, Clone)]
pub struct Message {
    /// the workflow message id — unique key of this emitted event message
    pub id: String,
    pub tid: String,
    pub name: String,
    pub state: MessageState,
    pub r#type: String,
    pub pid: String,
    pub nid: String,
    pub mid: String,
    pub uses: Option<String>,
    pub inputs: String,
    pub outputs: String,
    pub start_time: i64,
    pub end_time: i64,

    pub create_time: i64,
    pub timestamp: i64,

    /// Projected assignment of a human act (see `#assignment`).
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub delegator: Option<String>,
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub ref_msg_id: Option<String>,

    /// The run model's resource name (`rn`) — the subscription gate's fact
    /// (see [`crate::Message::rn`]). Additive: rows an earlier schema wrote
    /// read back as `None`.
    #[serde(default)]
    pub rn: Option<String>,

    pub v: i32,
}

impl DbCollectionIden for Message {
    fn iden() -> String {
        StoreIden::Messages.as_ref().to_string()
    }
    fn indexed_fields() -> &'static [&'static str] {
        &["pid", "tid", "nid", "timestamp"]
    }
    fn ordered_index_fields() -> &'static [&'static str] {
        &["timestamp"]
    }
    fn version() -> i32 {
        3
    }

    fn upcast(value: JsonValue) -> std::result::Result<Self, crate::StoreError> {
        let v = value.get("v").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        match v {
            3 => Self::upcast_current(value),
            2 => Self::migrate_v2(value),
            1 => Self::migrate_v1(value),
            0 => {
                // v0 → v1: move 'tag' field into inputs.options
                let mut value = value;
                if let JsonValue::Object(map) = &mut value {
                    let tag = map.remove("tag");
                    if let Some(tag) = tag
                        && let Some(JsonValue::String(inputs_str)) = map.get("inputs")
                    {
                        let mut inputs_map: serde_json::Map<String, JsonValue> =
                            serde_json::from_str(inputs_str).unwrap_or_default();
                        let options = inputs_map
                            .entry("options".to_string())
                            .or_insert_with(|| JsonValue::Object(serde_json::Map::new()));
                        if let JsonValue::Object(opts) = options {
                            opts.insert("tag".to_string(), tag);
                        }
                        map.insert(
                            "inputs".to_string(),
                            JsonValue::String(
                                serde_json::to_string(&inputs_map).unwrap_or_default(),
                            ),
                        );
                    }
                }
                Self::migrate_v1(value)
            }
            _ => Err(crate::StoreError::Store(format!(
                "unsupported message version: {}",
                v
            ))),
        }
    }
}

impl Message {
    /// A stable digest of the canonical fields that must not differ when the
    /// same message id is written twice. A retried outbox dispatch re-derives
    /// the row; `create` can then prove the id names the same content instead
    /// of silently overwriting or duplicating a logical message.
    pub(crate) fn content_hash(&self) -> u64 {
        let mut bytes = Vec::new();
        for part in [
            self.id.as_str(),
            self.tid.as_str(),
            self.name.as_str(),
            self.state.as_ref(),
            self.r#type.as_str(),
            self.pid.as_str(),
            self.nid.as_str(),
            self.mid.as_str(),
            self.uses.as_deref().unwrap_or_default(),
            self.inputs.as_str(),
            self.outputs.as_str(),
            self.owner.as_deref().unwrap_or_default(),
            self.assignee.as_deref().unwrap_or_default(),
            self.delegator.as_deref().unwrap_or_default(),
            self.ref_msg_id.as_deref().unwrap_or_default(),
        ] {
            bytes.extend_from_slice(part.as_bytes());
            bytes.push(0);
        }
        for number in [
            self.start_time,
            self.end_time,
            self.timestamp,
            self.rev as i64,
        ] {
            bytes.extend_from_slice(&number.to_be_bytes());
        }
        xxhash_rust::xxh3::xxh3_64(&bytes)
    }

    /// Whether a row already stored under this id carries the same logical
    /// message. Timestamps and assignment projection are part of the content:
    /// a retry with a different window or owner under one id is corruption,
    /// not a duplicate to accept.
    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.content_hash() == other.content_hash()
    }

    /// v1 → v2: v1 rows were merged delivery records keyed by the message id
    /// (id == msg id, single delivery, embedded channel/status fields).
    /// Dropping the delivery-only fields yields the canonical message row —
    /// the row key stays the message id, delivery state moves to the
    /// separated `deliveries` collection. Extra JSON fields are ignored by
    /// serde, only the version needs bumping.
    fn migrate_v1(mut value: JsonValue) -> std::result::Result<Self, crate::StoreError> {
        if let JsonValue::Object(map) = &mut value {
            map.insert(
                "v".to_string(),
                JsonValue::Number(serde_json::Number::from(2)),
            );
        }
        Self::migrate_v2(value)
    }

    /// v2 → v3: the assignment projection (`owner`, `assignee`, `delegator`,
    /// `rev`, `ref_msg_id`) was added. Old rows carry none of them; every
    /// field is `#[serde(default)]`, so bumping the version is the whole
    /// migration. A row a v3 kernel wrote may still carry a `delegatee` key;
    /// serde ignores it — the identity is the assignee.
    fn migrate_v2(mut value: JsonValue) -> std::result::Result<Self, crate::StoreError> {
        if let JsonValue::Object(map) = &mut value {
            map.insert(
                "v".to_string(),
                JsonValue::Number(serde_json::Number::from(3)),
            );
        }
        Self::upcast_current(value)
    }
}

impl fmt::Display for DeliveryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DeliveryStatus::Created => "created",
            DeliveryStatus::Acked => "acked",
            DeliveryStatus::Completed => "completed",
            DeliveryStatus::Error => "error",
            DeliveryStatus::Delivered => "delivered",
            DeliveryStatus::Superseded => "superseded",
        })
    }
}

impl From<i8> for DeliveryStatus {
    fn from(value: i8) -> Self {
        match value {
            1 => DeliveryStatus::Acked,
            2 => DeliveryStatus::Completed,
            3 => DeliveryStatus::Error,
            4 => DeliveryStatus::Delivered,
            5 => DeliveryStatus::Superseded,
            _ => DeliveryStatus::Created,
        }
    }
}

impl From<DeliveryStatus> for i8 {
    fn from(val: DeliveryStatus) -> i8 {
        match val {
            DeliveryStatus::Created => 0,
            DeliveryStatus::Acked => 1,
            DeliveryStatus::Completed => 2,
            DeliveryStatus::Error => 3,
            DeliveryStatus::Delivered => 4,
            DeliveryStatus::Superseded => 5,
        }
    }
}

impl DeliveryStatus {
    /// Whether the row can never transition again, so it does not keep its
    /// process alive. `Error` is deliberately not settled: only a manual
    /// resend/clear resolves it.
    pub fn is_settled(self) -> bool {
        matches!(self, DeliveryStatus::Completed | DeliveryStatus::Superseded)
    }
}

impl From<DeliveryStatus> for i64 {
    fn from(val: DeliveryStatus) -> Self {
        match val {
            DeliveryStatus::Created => 0,
            DeliveryStatus::Acked => 1,
            DeliveryStatus::Completed => 2,
            DeliveryStatus::Error => 3,
            DeliveryStatus::Delivered => 4,
            DeliveryStatus::Superseded => 5,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value as JsonValue;

    #[test]
    fn store_data_message_status_to_i8() {
        let created: i8 = DeliveryStatus::Created.into();
        assert_eq!(created, 0);

        let created: i8 = DeliveryStatus::Acked.into();
        assert_eq!(created, 1);

        let created: i8 = DeliveryStatus::Completed.into();
        assert_eq!(created, 2);

        let created: i8 = DeliveryStatus::Error.into();
        assert_eq!(created, 3);

        let created: i8 = DeliveryStatus::Delivered.into();
        assert_eq!(created, 4);

        let created: i8 = DeliveryStatus::Superseded.into();
        assert_eq!(created, 5);
    }

    #[test]
    fn store_data_i8_to_message_status() {
        let created: DeliveryStatus = 0.into();
        assert_eq!(created, DeliveryStatus::Created);

        let created: DeliveryStatus = 1.into();
        assert_eq!(created, DeliveryStatus::Acked);

        let created: DeliveryStatus = 2.into();
        assert_eq!(created, DeliveryStatus::Completed);

        let created: DeliveryStatus = 3.into();
        assert_eq!(created, DeliveryStatus::Error);

        let created: DeliveryStatus = 4.into();
        assert_eq!(created, DeliveryStatus::Delivered);

        let created: DeliveryStatus = 5.into();
        assert_eq!(created, DeliveryStatus::Superseded);

        let created: DeliveryStatus = 100.into();
        assert_eq!(created, DeliveryStatus::Created);
    }

    #[test]
    fn store_data_message_status_to_string() {
        assert_eq!(DeliveryStatus::Created.to_string(), "created");
        assert_eq!(DeliveryStatus::Acked.to_string(), "acked");
        assert_eq!(DeliveryStatus::Completed.to_string(), "completed");
        assert_eq!(DeliveryStatus::Error.to_string(), "error");
        assert_eq!(DeliveryStatus::Delivered.to_string(), "delivered");
        assert_eq!(DeliveryStatus::Superseded.to_string(), "superseded");
        assert!(DeliveryStatus::Superseded.is_settled());
        assert!(DeliveryStatus::Completed.is_settled());
        assert!(!DeliveryStatus::Acked.is_settled());
        assert!(!DeliveryStatus::Error.is_settled());
    }

    fn message_json(v: i32, extra: bool) -> JsonValue {
        let mut map = serde_json::Map::new();
        map.insert("id".to_string(), JsonValue::String("m1".to_string()));
        map.insert("tid".to_string(), JsonValue::String("t1".to_string()));
        map.insert("name".to_string(), JsonValue::String("test".to_string()));
        map.insert(
            "state".to_string(),
            JsonValue::String("completed".to_string()),
        );
        map.insert("type".to_string(), JsonValue::String("step".to_string()));
        map.insert("pid".to_string(), JsonValue::String("p1".to_string()));
        map.insert("nid".to_string(), JsonValue::String("n1".to_string()));
        map.insert("mid".to_string(), JsonValue::String("mid1".to_string()));
        map.insert("uses".to_string(), JsonValue::String("pack".to_string()));
        map.insert("inputs".to_string(), JsonValue::String("{}".to_string()));
        map.insert("outputs".to_string(), JsonValue::String("{}".to_string()));
        map.insert(
            "start_time".to_string(),
            JsonValue::Number(serde_json::Number::from(0)),
        );
        map.insert(
            "end_time".to_string(),
            JsonValue::Number(serde_json::Number::from(0)),
        );
        map.insert(
            "create_time".to_string(),
            JsonValue::Number(serde_json::Number::from(0)),
        );
        map.insert(
            "timestamp".to_string(),
            JsonValue::Number(serde_json::Number::from(1000)),
        );
        if extra {
            // legacy merged-delivery fields — must be dropped on upcast
            map.insert("chan_id".to_string(), JsonValue::String("ch1".to_string()));
            map.insert(
                "chan_pattern".to_string(),
                JsonValue::String("*:*:*:*".to_string()),
            );
            map.insert("msg_id".to_string(), JsonValue::String("m1".to_string()));
            map.insert(
                "status".to_string(),
                JsonValue::Number(serde_json::Number::from(0)),
            );
            map.insert(
                "retry_times".to_string(),
                JsonValue::Number(serde_json::Number::from(3)),
            );
            map.insert(
                "update_time".to_string(),
                JsonValue::Number(serde_json::Number::from(2000)),
            );
        }
        map.insert(
            "v".to_string(),
            JsonValue::Number(serde_json::Number::from(v)),
        );
        JsonValue::Object(map)
    }

    #[test]
    fn upcast_v0_with_tag_strips_tag() {
        let mut map = match message_json(0, false) {
            JsonValue::Object(map) => map,
            _ => unreachable!(),
        };
        map.insert("tag".to_string(), JsonValue::String("old-tag".to_string()));

        let msg = Message::upcast(JsonValue::Object(map)).unwrap();
        assert_eq!(msg.id, "m1");
        assert_eq!(msg.v, 3);
        // verify tag moved into inputs.options
        let inputs: JsonValue = serde_json::from_str(&msg.inputs).unwrap();
        assert_eq!(inputs["options"]["tag"].as_str().unwrap(), "old-tag");
    }

    #[test]
    fn upcast_v1_merged_row_becomes_canonical() {
        let msg = Message::upcast(message_json(1, true)).unwrap();
        assert_eq!(msg.id, "m1");
        assert_eq!(msg.v, 3);
    }

    #[test]
    fn upcast_v2_canonical_passes_through() {
        let msg = Message::upcast(message_json(2, false)).unwrap();
        assert_eq!(msg.id, "m1");
        assert_eq!(msg.v, 3);
        // A v2 row predates the assignment projection: the new fields read
        // their serde defaults.
        assert_eq!(msg.owner, None);
        assert_eq!(msg.assignee, None);
        assert_eq!(msg.rev, 0);
        assert_eq!(msg.ref_msg_id, None);
    }

    #[test]
    fn message_metadata_and_i64_status_conversion() {
        assert_eq!(Message::iden(), "messages");
        assert_eq!(Message::ordered_index_fields(), &["timestamp"]);
        assert_eq!(Message::version(), 3);

        let values = [
            (DeliveryStatus::Created, 0i64),
            (DeliveryStatus::Acked, 1),
            (DeliveryStatus::Completed, 2),
            (DeliveryStatus::Error, 3),
            (DeliveryStatus::Delivered, 4),
            (DeliveryStatus::Superseded, 5),
        ];
        for (status, expected) in values {
            let as_i64: i64 = status.into();
            assert_eq!(as_i64, expected);
        }
    }

    #[test]
    fn upcast_rejects_unknown_version() {
        let err = Message::upcast(message_json(9, false)).unwrap_err();
        assert!(err.to_string().contains("unsupported message version: 9"));
    }

    #[test]
    fn upcast_v0_non_object_and_without_tag_migrates() {
        // v0 without a tag, and a v0 body that is not an object at all: both
        // just bump the version and decode.
        let plain = Message::upcast(message_json(0, false)).unwrap();
        assert_eq!(plain.v, 3);

        let err = Message::upcast(JsonValue::Null).unwrap_err();
        assert!(err.to_string().contains("invalid type"));
    }

    #[test]
    fn upcast_v0_tag_with_non_object_options_keeps_inputs() {
        let mut map = match message_json(0, false) {
            JsonValue::Object(map) => map,
            _ => unreachable!(),
        };
        map.insert("tag".to_string(), JsonValue::String("old".to_string()));
        map.insert(
            "inputs".to_string(),
            JsonValue::String("{\"options\":7}".to_string()),
        );
        let msg = Message::upcast(JsonValue::Object(map)).unwrap();
        let inputs: JsonValue = serde_json::from_str(&msg.inputs).unwrap();
        assert_eq!(inputs["options"], JsonValue::Number(7.into()));
    }
}
