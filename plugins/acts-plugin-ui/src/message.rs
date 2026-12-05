//! The `type: "ui"` wire shape, plugin-side. One provider envelope per
//! message; `inputs.options` carries `pid`/`tid` so a client can subscribe
//! with glob filters (`channel.rs` matches custom options against exactly
//! this map). The kernel's delivery gates key on the message *type* only —
//! the envelope and its routing keys are this dialect's vocabulary.

use acts::ui::{shortid, timestamp};
use acts::{Message, MessageState, UiContext};
use serde_json::{Value as JsonValue, json};

/// The message type the envelopes ride.
pub(crate) const MESSAGE_TYPE: &str = acts::ui::MESSAGE_TYPE;

/// Wire keys of a `type: "ui"` message's `inputs` — public: a client
/// reading the render stream addresses the envelope and its routing facts
/// through them (the CLI/web subscriptions, the shipped examples).
pub const WIRE_PROVIDER: &str = "provider";
pub const WIRE_SURFACE: &str = "surfaceId";
pub const WIRE_ENVELOPE: &str = "ui";
pub const WIRE_OPTIONS: &str = "options";

/// Wrap one envelope per message. `inputs.options` carries `pid`/`tid` so a
/// client can subscribe with glob filters (`channel.rs` matches custom
/// options against exactly this map); `inputs.ui` is the envelope itself.
pub(crate) fn envelope_messages(
    ctx: &UiContext,
    provider: &str,
    surface: &str,
    envelopes: &[JsonValue],
    state: MessageState,
    name: &str,
) -> Vec<Message> {
    envelopes
        .iter()
        .map(|envelope| {
            let mut message = Message {
                id: shortid(),
                r#type: MESSAGE_TYPE.to_string(),
                name: name.to_string(),
                pid: ctx.pid.clone(),
                tid: ctx.tid.clone(),
                nid: ctx.nid.clone(),
                mid: ctx.mid.clone(),
                state,
                timestamp: timestamp(),
                // The delivery gate answers a `type: "ui"` envelope exactly
                // like a workflow message: the act's people see it, and a
                // subject holding the run's resource grant sees it. A render
                // prepared for one caller is therefore never leaked to a
                // subscriber the resource policy does not admit.
                rn: ctx.rn.clone(),
                owner: ctx.owner.clone(),
                assignee: ctx.assignee.clone(),
                ..Default::default()
            };
            message.inputs.set(WIRE_PROVIDER, provider);
            message.inputs.set(WIRE_SURFACE, surface);
            message.inputs.set(WIRE_ENVELOPE, envelope.clone());
            // the pid/tid map the channel's custom-options glob matches, so a
            // client subscribes to exactly this act's render stream
            message
                .inputs
                .set(WIRE_OPTIONS, json!({ "pid": ctx.pid, "tid": ctx.tid }));

            message
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> UiContext {
        UiContext {
            pid: "p1".to_string(),
            tid: "t1".to_string(),
            nid: "approve".to_string(),
            mid: "m1".to_string(),
            name: "approve".to_string(),
            state: "interrupted".to_string(),
            uses: None,
            owner: Some("alice".to_string()),
            assignee: Some("alice".to_string()),
            rn: Some("orders:eu".to_string()),
            inputs: Default::default(),
            source: acts::UiSource {
                ui: None,
                params: json!({}),
            },
            args: Default::default(),
        }
    }

    #[test]
    fn ui_envelope_messages_carry_the_routing_and_the_envelope() {
        let ctx = ctx();
        let messages = envelope_messages(
            &ctx,
            "test.provider",
            "p1/t1",
            &[json!({"one": 1}), json!({"two": 2})],
            MessageState::Created,
            "render",
        );
        assert_eq!(messages.len(), 2);
        for (index, message) in messages.iter().enumerate() {
            assert_eq!(message.r#type, "ui");
            assert_eq!(message.name, "render");
            assert_eq!(message.state, MessageState::Created);
            assert_eq!(message.pid, "p1");
            assert_eq!(message.tid, "t1");
            assert_eq!(message.nid, "approve");
            assert_eq!(message.mid, "m1");
            // the delivery gate's facts ride the message
            assert_eq!(message.rn.as_deref(), Some("orders:eu"));
            assert_eq!(message.owner.as_deref(), Some("alice"));
            assert_eq!(message.assignee.as_deref(), Some("alice"));
            assert_eq!(
                message.inputs.get::<String>(WIRE_PROVIDER).unwrap(),
                "test.provider"
            );
            assert_eq!(message.inputs.get::<String>(WIRE_SURFACE).unwrap(), "p1/t1");
            let envelope: JsonValue = message.inputs.get(WIRE_ENVELOPE).unwrap();
            assert_eq!(
                envelope,
                if index == 0 {
                    json!({"one": 1})
                } else {
                    json!({"two": 2})
                }
            );
        }
        // distinct message ids
        assert_ne!(messages[0].id, messages[1].id);
    }

    #[test]
    fn ui_close_messages_carry_the_terminal_state() {
        let messages = envelope_messages(
            &ctx(),
            "test.provider",
            "p1/t1",
            &[json!({"kind": "delete"})],
            MessageState::Completed,
            "close",
        );
        assert_eq!(messages[0].state, MessageState::Completed);
        assert_eq!(messages[0].name, "close");
    }
}
