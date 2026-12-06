mod action;
mod emitter;
mod message;
#[cfg(feature = "delivery")]
mod targets;

#[cfg(feature = "delivery")]
pub(crate) use targets::{DeliveryTarget, DeliveryTargets};

use crate::{ActError, Result};
pub use action::Action;
pub(crate) use emitter::ActWorkflowMessageHandle;
pub use emitter::Emitter;
pub(crate) use emitter::ProcessGate;
pub use message::{Message, MessageState};

use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Clone)]
pub struct Event<T> {
    inner: T,
    /// Whether this event rode the synthetic request path
    /// (`Emitter::emit_req`). Such an event is transient — the ack/redelivery
    /// store never sees it. Authorization is its fetch-request gate; the
    /// delivery path additionally applies the resource gate to the `ui`
    /// envelope stream, whose messages carry the act's `rn`/owner/assignee.
    req: bool,
}

#[derive(
    Serialize,
    Deserialize,
    Debug,
    Clone,
    Default,
    Eq,
    PartialEq,
    strum::AsRefStr,
    strum::EnumString,
    strum::EnumIter,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum EventAction {
    #[default]
    Next,
    Submit,
    Back,
    Cancel,
    Abort,
    Skip,
    Error,
    Push,
    Remove,
    /// Transfer — move an assigned human act's owner to another enabled user
    /// without deciding it. The act keeps its execution and state; only the
    /// task's `#assignment` changes.
    Transfer,
    /// Delegate — let another business user decide an assigned human act for
    /// its owner until the delegation expires or is revoked. The act keeps its
    /// execution, state and owner; only `#delegation` and the assignee change.
    Delegate,
    /// Undelegate — revoke the act's delegation: the owner becomes the
    /// assignee again and the delegatee can no longer decide.
    Undelegate,
    /// Remind — a non-owner urges an assigned human act: the reminder record
    /// addresses the act's current owner (a transferred task additionally
    /// announces an `acts.core.msg` to the transfer target). It decides
    /// nothing and moves no assignment.
    Remind,
}

impl EventAction {
    pub fn parse(v: &str) -> Result<Self> {
        Self::from_str(v)
            .map_err(|_| ActError::Action(format!("cannot find the action define '{v}'")))
    }
}

impl<T> std::ops::Deref for Event<T>
where
    T: std::fmt::Debug + Clone,
{
    type Target = T;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T> Event<T>
where
    T: std::fmt::Debug + Clone,
{
    pub fn inner(&self) -> &T {
        &self.inner
    }

    pub fn from_inner(inner: T) -> Self {
        Self { inner, req: false }
    }

    /// Wrap an event emitted through `Emitter::emit_req`: its fetch-request
    /// gate answered admission, and the delivery path keeps it out of the
    /// ack/redelivery store (a request is transient). The `ui` envelope
    /// stream is still resource-gated there by its `rn`/owner/assignee.
    pub(crate) fn from_req(inner: T) -> Self {
        Self { inner, req: true }
    }

    /// Whether the event rode the synthetic request path.
    pub(crate) fn is_req(&self) -> bool {
        self.req
    }
}

impl<T> std::fmt::Debug for Event<T>
where
    T: std::fmt::Debug + Clone,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_fmt(format_args!("{:?}", self.inner))
    }
}

impl std::fmt::Display for EventAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_a_wire_name_and_reports_an_unknown_one() {
        assert_eq!(EventAction::parse("next").unwrap(), EventAction::Next);
        assert_eq!(EventAction::parse("push").unwrap(), EventAction::Push);
        assert_eq!(EventAction::parse("remove").unwrap(), EventAction::Remove);
        assert_eq!(
            EventAction::parse("transfer").unwrap(),
            EventAction::Transfer
        );
        assert_eq!(
            EventAction::parse("delegate").unwrap(),
            EventAction::Delegate
        );
        assert_eq!(
            EventAction::parse("undelegate").unwrap(),
            EventAction::Undelegate
        );
        assert_eq!(EventAction::parse("remind").unwrap(), EventAction::Remind);
        let err = EventAction::parse("no_such_action").unwrap_err();
        assert!(
            err.to_string()
                .contains("cannot find the action define 'no_such_action'"),
            "got: {err}"
        );
    }

    #[test]
    fn display_matches_the_wire_name() {
        assert_eq!(EventAction::Next.to_string(), "next");
        assert_eq!(EventAction::Submit.to_string(), "submit");
        assert_eq!(EventAction::Push.to_string(), "push");
        assert_eq!(EventAction::Remove.to_string(), "remove");
        assert_eq!(EventAction::Transfer.to_string(), "transfer");
        assert_eq!(EventAction::Delegate.to_string(), "delegate");
        assert_eq!(EventAction::Undelegate.to_string(), "undelegate");
        assert_eq!(EventAction::Remind.to_string(), "remind");
    }

    #[test]
    fn an_event_wraps_its_inner_value() {
        let event = Event::from_inner(7u8);
        assert_eq!(*event, 7);
        assert_eq!(event.inner(), &7);
        assert_eq!(format!("{event:?}"), "7");
    }
}
