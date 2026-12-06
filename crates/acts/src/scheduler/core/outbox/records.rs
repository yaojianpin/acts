use std::fmt;

pub(crate) const MAX_OUTBOX_PROCESS_ID_BYTES: usize = 1024;
pub(crate) const MAX_OUTBOX_KEY_BYTES: usize = 1024;
pub(crate) const MAX_OUTBOX_OWNER_BYTES: usize = 512;
pub(crate) const MAX_OUTBOX_TOPIC_BYTES: usize = 512;
pub(crate) const MAX_OUTBOX_PAYLOAD_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_OUTBOX_DIAGNOSTIC_BYTES: usize = 4096;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct OutboxId {
    pub(crate) process_id: String,
    pub(crate) key: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DeliveryClaim {
    pub(crate) owner: String,
    pub(crate) fence: u64,
    pub(crate) lease_until_ms: i64,
    pub(crate) heartbeat_revision: u64,
}

/// What the transport proved before the outbox record became `Delivered`.
///
/// A bare string cannot say whether the next layer exists, so every new
/// delivery writes the typed variant. `Legacy` is only the read-side shape of
/// a record written by an older build: verification treats it as unverifiable
/// (and `shadow` specifically as a lost delivery), never as a durable proof.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OutboxReceipt {
    DurableMessage(DurableMessageReceipt),
    Legacy(String),
}

impl OutboxReceipt {
    /// The typed receipt of a durable message handover (`delivery` feature:
    /// only the durable publisher confirms with it).
    #[cfg(feature = "delivery")]
    pub(crate) fn durable(receipt: DurableMessageReceipt) -> Self {
        Self::DurableMessage(receipt)
    }

    pub(crate) fn legacy(value: impl Into<String>) -> Self {
        Self::Legacy(value.into())
    }

    pub(crate) fn as_legacy(&self) -> Option<&str> {
        match self {
            Self::Legacy(value) => Some(value),
            Self::DurableMessage(_) => None,
        }
    }

    pub(crate) fn validate(&self) -> bool {
        match self {
            Self::DurableMessage(receipt) => receipt.validate(),
            Self::Legacy(value) => valid_diagnostic(value),
        }
    }
}

impl From<&str> for OutboxReceipt {
    fn from(value: &str) -> Self {
        Self::Legacy(value.to_string())
    }
}

impl From<String> for OutboxReceipt {
    fn from(value: String) -> Self {
        Self::Legacy(value)
    }
}

/// A durable handover to the message layer: the canonical message id, a hash
/// over its stored content, and the delivery rows created for it. Recovery
/// can read the message by id and prove the content still matches; a missing
/// message (or a different hash) is corruption, not a successful delivery.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DurableMessageReceipt {
    pub(crate) message_id: String,
    pub(crate) payload_hash: u64,
    pub(crate) delivery_count: u32,
    pub(crate) delivery_hash: u64,
}

impl DurableMessageReceipt {
    pub(crate) fn validate(&self) -> bool {
        !self.message_id.trim().is_empty()
            && self.message_id.len() <= MAX_OUTBOX_KEY_BYTES
            && self.delivery_count <= 65_535
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OutboxState {
    Pending { available_at_ms: i64 },
    Claimed(DeliveryClaim),
    DeliveryUnknown { reason: String },
    Delivered { receipt: OutboxReceipt },
    Quarantined { reason: String },
}
impl OutboxState {
    #[cfg(test)]
    pub(crate) fn is_terminal(&self) -> bool {
        matches!(self, Self::Delivered { .. } | Self::Quarantined { .. })
    }
    pub(crate) fn is_dispatchable(&self, now_ms: i64) -> bool {
        match self {
            Self::Pending { available_at_ms } => now_ms >= *available_at_ms,
            // An expired claim is dispatchable again: whoever held it never
            // confirmed (a crash mid-delivery, or a confirmation whose guarded
            // write lost to a concurrent commit), and nobody else ever
            // revisits the record — so its message would never be delivered
            // again and the run whose rows wait on it would never settle.
            Self::Claimed(claim) => now_ms >= claim.lease_until_ms,
            _ => false,
        }
    }
}

/// One immutable message and its authoritative delivery lifecycle.
/// Retry policy is deliberately external: this aggregate records only the next
/// application-selected availability instant and never invents backoff or a DLQ.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct OutboxRecord {
    pub(crate) id: OutboxId,
    pub(crate) topic: String,
    pub(crate) payload: String,
    pub(crate) state: OutboxState,
    pub(crate) attempt: u32,
    pub(crate) last_fence: u64,
    pub(crate) revision: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OutboxEvent {
    Claim {
        claim: DeliveryClaim,
        now_ms: i64,
    },
    ConfirmDelivered {
        claim: DeliveryClaim,
        receipt: OutboxReceipt,
        now_ms: i64,
    },
    Reschedule {
        claim: DeliveryClaim,
        available_at_ms: i64,
        error: String,
        now_ms: i64,
    },
    MarkDeliveryUnknown {
        claim: DeliveryClaim,
        reason: String,
        now_ms: i64,
    },
    Quarantine {
        reason: String,
    },
}

impl OutboxRecord {
    pub(crate) fn pending(
        id: OutboxId,
        topic: String,
        payload: String,
        available_at_ms: i64,
    ) -> Result<Self, OutboxError> {
        let record = Self {
            id,
            topic,
            payload,
            state: OutboxState::Pending { available_at_ms },
            attempt: 0,
            last_fence: 0,
            revision: 0,
        };
        record.validate()?;
        Ok(record)
    }

    pub(crate) fn validate(&self) -> Result<(), OutboxError> {
        validate_bounded_text(
            &self.id.process_id,
            MAX_OUTBOX_PROCESS_ID_BYTES,
            OutboxError::InvalidProcessId,
        )?;
        validate_bounded_text(&self.id.key, MAX_OUTBOX_KEY_BYTES, OutboxError::InvalidKey)?;
        validate_bounded_text(
            &self.topic,
            MAX_OUTBOX_TOPIC_BYTES,
            OutboxError::InvalidTopic,
        )?;
        if self.payload.len() > MAX_OUTBOX_PAYLOAD_BYTES {
            return Err(OutboxError::PayloadTooLarge);
        }

        if u64::from(self.attempt) != self.last_fence || self.revision < u64::from(self.attempt) {
            return Err(OutboxError::CounterInvariant);
        }

        match &self.state {
            OutboxState::Pending { .. } => {}
            OutboxState::Claimed(claim) => {
                if self.attempt == 0
                    || !valid_persisted_claim(claim)
                    || claim.fence != self.last_fence
                {
                    return Err(OutboxError::InvalidPersistedState);
                }
            }
            OutboxState::DeliveryUnknown { reason } => {
                if self.attempt == 0 || !valid_diagnostic(reason) {
                    return Err(OutboxError::InvalidPersistedState);
                }
            }
            OutboxState::Quarantined { reason } => {
                if !valid_diagnostic(reason) {
                    return Err(OutboxError::InvalidPersistedState);
                }
            }
            OutboxState::Delivered { receipt } => {
                if self.attempt == 0 || !receipt.validate() {
                    return Err(OutboxError::InvalidPersistedState);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn evolve(&self, event: OutboxEvent) -> Result<Self, OutboxError> {
        use OutboxEvent as E;
        use OutboxState as S;
        let mut attempt = self.attempt;
        let mut last_fence = self.last_fence;
        let state = match (&self.state, event) {
            (S::Pending { available_at_ms }, E::Claim { claim, now_ms })
                if now_ms >= *available_at_ms
                    && claim.lease_until_ms > now_ms
                    && valid_initial_claim(&claim, self.last_fence) =>
            {
                attempt = attempt.checked_add(1).ok_or(OutboxError::AttemptOverflow)?;
                last_fence = claim.fence;
                S::Claimed(claim)
            }
            // Taking over a claim whose lease expired: its owner is gone (or
            // its confirmation lost its commit), so the record moves to the
            // next fenced claim. The delivery may repeat — at-least-once is
            // the contract the transport already has, and the alternative is a
            // record no one ever revisits.
            (S::Claimed(current), E::Claim { claim, now_ms })
                if now_ms >= current.lease_until_ms
                    && claim.lease_until_ms > now_ms
                    && valid_initial_claim(&claim, self.last_fence) =>
            {
                attempt = attempt.checked_add(1).ok_or(OutboxError::AttemptOverflow)?;
                last_fence = claim.fence;
                S::Claimed(claim)
            }
            (
                S::Claimed(current),
                E::ConfirmDelivered {
                    claim,
                    receipt,
                    now_ms,
                },
            ) if current == &claim && now_ms < current.lease_until_ms && receipt.validate() => {
                S::Delivered { receipt }
            }
            (
                S::Claimed(current),
                E::Reschedule {
                    claim,
                    available_at_ms,
                    error,
                    now_ms,
                },
            ) if current == &claim
                && now_ms < current.lease_until_ms
                && valid_diagnostic(&error) =>
            {
                S::Pending { available_at_ms }
            }
            (
                S::Claimed(current),
                E::MarkDeliveryUnknown {
                    claim,
                    reason,
                    now_ms,
                },
            ) if current == &claim
                && now_ms < current.lease_until_ms
                && valid_diagnostic(&reason) =>
            {
                S::DeliveryUnknown { reason }
            }
            (S::Pending { .. }, E::Quarantine { reason })
            | (S::Claimed(_), E::Quarantine { reason })
            | (S::DeliveryUnknown { .. }, E::Quarantine { reason })
                if valid_diagnostic(&reason) =>
            {
                S::Quarantined { reason }
            }
            _ => return Err(OutboxError::InvalidTransition),
        };
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(OutboxError::RevisionOverflow)?;
        let record = Self {
            id: self.id.clone(),
            topic: self.topic.clone(),
            payload: self.payload.clone(),
            state,
            attempt,
            last_fence,
            revision,
        };
        record.validate()?;
        Ok(record)
    }
}

fn validate_bounded_text(value: &str, max: usize, error: OutboxError) -> Result<(), OutboxError> {
    if value.trim().is_empty() || value.len() > max {
        Err(error)
    } else {
        Ok(())
    }
}
fn valid_diagnostic(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= MAX_OUTBOX_DIAGNOSTIC_BYTES
}
fn valid_persisted_claim(claim: &DeliveryClaim) -> bool {
    !claim.owner.trim().is_empty()
        && claim.owner.len() <= MAX_OUTBOX_OWNER_BYTES
        && claim.fence > 0
        && claim.lease_until_ms != i64::MIN
}
fn valid_initial_claim(claim: &DeliveryClaim, last_fence: u64) -> bool {
    valid_persisted_claim(claim)
        && claim.heartbeat_revision == 0
        && last_fence.checked_add(1) == Some(claim.fence)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum OutboxError {
    InvalidProcessId,
    InvalidKey,
    InvalidTopic,
    PayloadTooLarge,
    InvalidTransition,
    InvalidPersistedState,
    CounterInvariant,
    AttemptOverflow,
    RevisionOverflow,
}
impl fmt::Display for OutboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "outbox error: {self:?}")
    }
}
impl std::error::Error for OutboxError {}

#[cfg(test)]
mod tests {
    use super::*;
    fn record() -> OutboxRecord {
        OutboxRecord::pending(
            OutboxId {
                process_id: "p".into(),
                key: "event:1".into(),
            },
            "task.completed".into(),
            "{}".into(),
            0,
        )
        .unwrap()
    }
    fn claim(owner: &str, fence: u64) -> DeliveryClaim {
        DeliveryClaim {
            owner: owner.into(),
            fence,
            lease_until_ms: 100,
            heartbeat_revision: 0,
        }
    }
    /// A claim whose lease expired is work again — the only way a record whose
    /// owner never confirmed it (a crash mid-delivery, a confirmation that
    /// lost its own commit) is ever delivered, and what keeps the run whose
    /// rows wait on it from leaking forever. A live claim stays exclusive.
    #[test]
    fn an_expired_claim_is_taken_over_and_a_live_one_is_not() {
        let held = record()
            .evolve(OutboxEvent::Claim {
                claim: claim("a", 1),
                now_ms: 0,
            })
            .unwrap();
        assert!(matches!(held.state, OutboxState::Claimed(_)));
        assert!(
            !held.state.is_dispatchable(99),
            "a live claim is not work again"
        );
        assert!(held.state.is_dispatchable(100), "the expiry instant is due");

        // a live claim refuses the take-over …
        assert!(
            held.evolve(OutboxEvent::Claim {
                claim: claim("b", 2),
                now_ms: 99,
            })
            .is_err()
        );
        // … an expired one takes it, at the next fence
        let mut successor = claim("b", 2);
        successor.lease_until_ms = 200;
        let taken = held
            .evolve(OutboxEvent::Claim {
                claim: successor.clone(),
                now_ms: 100,
            })
            .unwrap();
        assert_eq!(taken.state, OutboxState::Claimed(successor));
        assert_eq!(taken.attempt, 2);
        assert_eq!(taken.last_fence, 2);
    }

    #[test]
    fn unknown_delivery_is_not_automatically_dispatchable() {
        let claim = claim("a", 1);
        let unknown = record()
            .evolve(OutboxEvent::Claim {
                claim: claim.clone(),
                now_ms: 0,
            })
            .unwrap()
            .evolve(OutboxEvent::MarkDeliveryUnknown {
                claim,
                reason: "connection lost after send".into(),
                now_ms: 0,
            })
            .unwrap();
        assert!(!unknown.state.is_dispatchable(i64::MAX));
        assert!(!unknown.state.is_terminal());
    }
    #[test]
    fn retry_time_is_application_selected_and_quarantine_is_terminal() {
        let claim = claim("a", 1);
        let retry = record()
            .evolve(OutboxEvent::Claim {
                claim: claim.clone(),
                now_ms: 0,
            })
            .unwrap()
            .evolve(OutboxEvent::Reschedule {
                claim,
                available_at_ms: 100,
                error: "temporary".into(),
                now_ms: 0,
            })
            .unwrap();
        assert!(!retry.state.is_dispatchable(99));
        assert!(retry.state.is_dispatchable(100));
        let quarantined = retry
            .evolve(OutboxEvent::Quarantine {
                reason: "operator review".into(),
            })
            .unwrap();
        assert!(quarantined.state.is_terminal());
    }
    #[test]
    fn publication_rejects_oversized_payload_before_state_exists() {
        let error = OutboxRecord::pending(
            OutboxId {
                process_id: "p".into(),
                key: "k".into(),
            },
            "topic".into(),
            "x".repeat(MAX_OUTBOX_PAYLOAD_BYTES + 1),
            0,
        )
        .unwrap_err();
        assert_eq!(error, OutboxError::PayloadTooLarge);
    }
    #[test]
    fn validation_rejects_impossible_counter_combinations() {
        let mut invalid = record();
        invalid.attempt = 1;
        assert_eq!(invalid.validate(), Err(OutboxError::CounterInvariant));

        let mut invalid = record();
        invalid.last_fence = 1;
        assert_eq!(invalid.validate(), Err(OutboxError::CounterInvariant));

        let mut invalid = record();
        invalid.attempt = 1;
        invalid.last_fence = 1;
        invalid.revision = 0;
        assert_eq!(invalid.validate(), Err(OutboxError::CounterInvariant));
    }

    #[test]
    fn validation_rejects_claimed_or_delivered_without_a_real_attempt() {
        let mut claimed = record();
        claimed.state = OutboxState::Claimed(claim("a", 1));
        assert_eq!(claimed.validate(), Err(OutboxError::InvalidPersistedState));

        let mut delivered = record();
        delivered.state = OutboxState::Delivered {
            receipt: "impossible".into(),
        };
        assert_eq!(
            delivered.validate(),
            Err(OutboxError::InvalidPersistedState)
        );
    }

    #[test]
    fn every_reachable_state_remains_valid() {
        let initial = record();
        initial.validate().unwrap();
        let claim = claim("a", 1);
        let claimed = initial
            .evolve(OutboxEvent::Claim {
                claim: claim.clone(),
                now_ms: 0,
            })
            .unwrap();
        claimed.validate().unwrap();
        let unknown = claimed
            .evolve(OutboxEvent::MarkDeliveryUnknown {
                claim,
                reason: "uncertain".into(),
                now_ms: 0,
            })
            .unwrap();
        unknown.validate().unwrap();
        unknown
            .evolve(OutboxEvent::Quarantine {
                reason: "reviewed".into(),
            })
            .unwrap()
            .validate()
            .unwrap();
    }

    #[test]
    fn validation_rejects_impossible_persisted_state_combinations() {
        let mut malformed = record();
        malformed.attempt = 1;
        assert_eq!(malformed.validate(), Err(OutboxError::CounterInvariant));

        let mut malformed = record();
        malformed.state = OutboxState::Claimed(claim("worker", 1));
        assert_eq!(
            malformed.validate(),
            Err(OutboxError::InvalidPersistedState)
        );

        let mut malformed = record();
        malformed.state = OutboxState::DeliveryUnknown { reason: " ".into() };
        assert_eq!(
            malformed.validate(),
            Err(OutboxError::InvalidPersistedState)
        );
    }

    #[test]
    fn every_legal_transition_preserves_record_invariants() {
        let claimed = record()
            .evolve(OutboxEvent::Claim {
                claim: claim("a", 1),
                now_ms: 0,
            })
            .unwrap();
        assert_eq!(claimed.validate(), Ok(()));
        let delivered = claimed
            .evolve(OutboxEvent::ConfirmDelivered {
                claim: claim("a", 1),
                receipt: "ok".into(),
                now_ms: 0,
            })
            .unwrap();
        assert_eq!(delivered.validate(), Ok(()));
    }

    #[test]
    fn claim_time_boundary_matrix_is_strict() {
        let base = record();
        for (now_ms, lease_until_ms, accepted) in [
            (-1, 0, false),
            (0, 1, true),
            (99, 100, true),
            (100, 100, false),
            (101, 100, false),
        ] {
            let candidate = DeliveryClaim {
                owner: "worker".into(),
                fence: 1,
                lease_until_ms,
                heartbeat_revision: 0,
            };
            assert_eq!(
                base.evolve(OutboxEvent::Claim {
                    claim: candidate,
                    now_ms
                })
                .is_ok(),
                accepted,
                "claim boundary now={now_ms}, lease={lease_until_ms}",
            );
        }
    }

    #[test]
    fn state_event_matrix_rejects_every_unlisted_transition() {
        let pending = record();
        let active_claim = claim("worker", 1);
        let claimed = pending
            .evolve(OutboxEvent::Claim {
                claim: active_claim.clone(),
                now_ms: 0,
            })
            .unwrap();
        let unknown = claimed
            .evolve(OutboxEvent::MarkDeliveryUnknown {
                claim: active_claim.clone(),
                reason: "uncertain".into(),
                now_ms: 0,
            })
            .unwrap();
        let delivered = claimed
            .evolve(OutboxEvent::ConfirmDelivered {
                claim: active_claim.clone(),
                receipt: "receipt".into(),
                now_ms: 0,
            })
            .unwrap();
        let quarantined = pending
            .evolve(OutboxEvent::Quarantine {
                reason: "operator".into(),
            })
            .unwrap();

        let samples = [pending, claimed, unknown, delivered, quarantined];
        for record in samples {
            let before = record.clone();
            let events = [
                OutboxEvent::Claim {
                    claim: active_claim.clone(),
                    now_ms: 0,
                },
                OutboxEvent::ConfirmDelivered {
                    claim: active_claim.clone(),
                    receipt: "receipt".into(),
                    now_ms: 0,
                },
                OutboxEvent::Reschedule {
                    claim: active_claim.clone(),
                    available_at_ms: 200,
                    error: "retry".into(),
                    now_ms: 0,
                },
                OutboxEvent::MarkDeliveryUnknown {
                    claim: active_claim.clone(),
                    reason: "unknown".into(),
                    now_ms: 0,
                },
                OutboxEvent::Quarantine {
                    reason: "operator".into(),
                },
            ];
            for event in events {
                if let Ok(next) = record.evolve(event) {
                    next.validate().unwrap();
                    assert_eq!(next.id, before.id);
                    assert_eq!(next.topic, before.topic);
                    assert_eq!(next.payload, before.payload);
                    assert_eq!(next.revision, before.revision + 1);
                }
                assert_eq!(record, before, "evolve must be side-effect free");
            }
        }
    }

    #[test]
    fn textual_resource_boundary_matrix_uses_utf8_bytes() {
        let valid_ascii = "x".repeat(MAX_OUTBOX_TOPIC_BYTES);
        assert!(
            OutboxRecord::pending(
                OutboxId {
                    process_id: "p".into(),
                    key: "k".into()
                },
                valid_ascii,
                String::new(),
                0,
            )
            .is_ok()
        );

        let oversized_ascii = "x".repeat(MAX_OUTBOX_TOPIC_BYTES + 1);
        assert_eq!(
            OutboxRecord::pending(
                OutboxId {
                    process_id: "p".into(),
                    key: "k".into()
                },
                oversized_ascii,
                String::new(),
                0,
            )
            .unwrap_err(),
            OutboxError::InvalidTopic,
        );

        let multibyte = "€".repeat(MAX_OUTBOX_TOPIC_BYTES / 3 + 1);
        assert!(multibyte.chars().count() < MAX_OUTBOX_TOPIC_BYTES);
        assert!(multibyte.len() > MAX_OUTBOX_TOPIC_BYTES);
        assert_eq!(
            OutboxRecord::pending(
                OutboxId {
                    process_id: "p".into(),
                    key: "k".into()
                },
                multibyte,
                String::new(),
                0,
            )
            .unwrap_err(),
            OutboxError::InvalidTopic,
        );
    }

    #[test]
    fn identity_and_owner_resource_limits_are_enforced() {
        for (id, error) in [
            (
                OutboxId {
                    process_id: "p".repeat(MAX_OUTBOX_PROCESS_ID_BYTES + 1),
                    key: "k".into(),
                },
                OutboxError::InvalidProcessId,
            ),
            (
                OutboxId {
                    process_id: "p".into(),
                    key: "k".repeat(MAX_OUTBOX_KEY_BYTES + 1),
                },
                OutboxError::InvalidKey,
            ),
        ] {
            assert_eq!(
                OutboxRecord::pending(id, "topic".into(), String::new(), 0).unwrap_err(),
                error,
            );
        }

        let oversized_owner = DeliveryClaim {
            owner: "w".repeat(MAX_OUTBOX_OWNER_BYTES + 1),
            fence: 1,
            lease_until_ms: 1,
            heartbeat_revision: 0,
        };
        assert_eq!(
            record().evolve(OutboxEvent::Claim {
                claim: oversized_owner,
                now_ms: 0
            }),
            Err(OutboxError::InvalidTransition),
        );
    }

    #[test]
    fn integer_extreme_matrix_never_wraps_or_panics() {
        let mut attempt_max = record();
        attempt_max.attempt = u32::MAX;
        attempt_max.last_fence = u64::from(u32::MAX);
        attempt_max.revision = u64::from(u32::MAX);
        assert_eq!(
            attempt_max.evolve(OutboxEvent::Claim {
                claim: DeliveryClaim {
                    owner: "w".into(),
                    fence: u64::from(u32::MAX) + 1,
                    lease_until_ms: 1,
                    heartbeat_revision: 0,
                },
                now_ms: 0,
            }),
            Err(OutboxError::AttemptOverflow),
        );

        let mut revision_max = record();
        revision_max.revision = u64::MAX;
        assert_eq!(
            revision_max.evolve(OutboxEvent::Quarantine {
                reason: "stop".into()
            }),
            Err(OutboxError::RevisionOverflow),
        );

        let current = DeliveryClaim {
            owner: "w".into(),
            fence: 1,
            lease_until_ms: i64::MAX,
            heartbeat_revision: u64::MAX,
        };
        let mut claimed = record();
        claimed.state = OutboxState::Claimed(current);
        claimed.attempt = 1;
        claimed.last_fence = 1;
        claimed.revision = 1;
        assert_eq!(claimed.validate(), Ok(()));
    }

    #[test]
    fn terminal_states_are_closed_under_all_events() {
        let claim = claim("worker", 1);
        let claimed = record()
            .evolve(OutboxEvent::Claim {
                claim: claim.clone(),
                now_ms: 0,
            })
            .unwrap();
        let terminal = [
            claimed
                .evolve(OutboxEvent::ConfirmDelivered {
                    claim: claim.clone(),
                    receipt: "ok".into(),
                    now_ms: 0,
                })
                .unwrap(),
            record()
                .evolve(OutboxEvent::Quarantine {
                    reason: "stop".into(),
                })
                .unwrap(),
        ];
        for record in terminal {
            let before = record.clone();
            let events = [
                OutboxEvent::Claim {
                    claim: claim.clone(),
                    now_ms: 0,
                },
                OutboxEvent::ConfirmDelivered {
                    claim: claim.clone(),
                    receipt: "again".into(),
                    now_ms: 0,
                },
                OutboxEvent::Reschedule {
                    claim: claim.clone(),
                    available_at_ms: 200,
                    error: "retry".into(),
                    now_ms: 0,
                },
                OutboxEvent::MarkDeliveryUnknown {
                    claim: claim.clone(),
                    reason: "unknown".into(),
                    now_ms: 0,
                },
                OutboxEvent::Quarantine {
                    reason: "again".into(),
                },
            ];
            for event in events {
                assert_eq!(record.evolve(event), Err(OutboxError::InvalidTransition));
                assert_eq!(record, before);
            }
        }
    }

    fn audit_events(record: &OutboxRecord) -> Vec<OutboxEvent> {
        let next_fence = record.last_fence.saturating_add(1);
        let fresh = DeliveryClaim {
            owner: "audit-worker".into(),
            fence: next_fence,
            lease_until_ms: 10,
            heartbeat_revision: 0,
        };
        let current = match &record.state {
            OutboxState::Claimed(claim) => claim.clone(),
            _ => fresh.clone(),
        };
        vec![
            OutboxEvent::Claim {
                claim: fresh,
                now_ms: i64::MIN,
            },
            OutboxEvent::Claim {
                claim: DeliveryClaim {
                    owner: "audit-worker".into(),
                    fence: next_fence,
                    lease_until_ms: 101,
                    heartbeat_revision: 0,
                },
                now_ms: 100,
            },
            OutboxEvent::ConfirmDelivered {
                claim: current.clone(),
                receipt: "receipt".into(),
                now_ms: 0,
            },
            OutboxEvent::Reschedule {
                claim: current.clone(),
                available_at_ms: 20,
                error: "retry".into(),
                now_ms: 0,
            },
            OutboxEvent::MarkDeliveryUnknown {
                claim: current,
                reason: "unknown".into(),
                now_ms: 0,
            },
            OutboxEvent::Quarantine {
                reason: "audit".into(),
            },
        ]
    }

    #[test]
    fn bounded_state_space_audit_is_deterministic_and_invariant_preserving() {
        let initial = record();
        let mut frontier = vec![initial.clone()];
        let mut reached = vec![initial];
        for _depth in 0..6 {
            let mut next = Vec::new();
            for source in frontier {
                assert_eq!(source.validate(), Ok(()));
                for event in audit_events(&source) {
                    let before = source.clone();
                    let first = source.evolve(event.clone());
                    let second = source.evolve(event);
                    assert_eq!(first, second, "same state and event must be deterministic");
                    assert_eq!(source, before, "evolve must not mutate its source");
                    if let Ok(target) = first {
                        assert_eq!(target.validate(), Ok(()));
                        assert_eq!(target.revision, source.revision + 1);
                        assert_eq!(target.id, source.id);
                        assert_eq!(target.topic, source.topic);
                        assert_eq!(target.payload, source.payload);
                        if !reached.contains(&target) {
                            reached.push(target.clone());
                            next.push(target);
                        }
                    }
                }
            }
            frontier = next;
        }
        assert!(
            reached
                .iter()
                .any(|record| matches!(record.state, OutboxState::Delivered { .. }))
        );
        assert!(
            reached
                .iter()
                .any(|record| matches!(record.state, OutboxState::DeliveryUnknown { .. }))
        );
        assert!(
            reached
                .iter()
                .any(|record| matches!(record.state, OutboxState::Quarantined { .. }))
        );
        assert!(reached.iter().any(|record| record.attempt >= 2));
    }

    #[test]
    fn invalid_events_leave_all_observable_fields_unchanged() {
        let source = record();
        let invalid = OutboxEvent::ConfirmDelivered {
            claim: claim("nobody", 1),
            receipt: "impossible".into(),
            now_ms: 0,
        };
        assert_eq!(source.evolve(invalid), Err(OutboxError::InvalidTransition));
        assert_eq!(source, record());
    }

    #[test]
    fn expired_claim_cannot_publish_any_external_outcome() {
        let active = claim("worker", 1);
        let claimed = record()
            .evolve(OutboxEvent::Claim {
                claim: active.clone(),
                now_ms: 0,
            })
            .unwrap();
        let expired_at = active.lease_until_ms;
        let outcomes = [
            OutboxEvent::ConfirmDelivered {
                claim: active.clone(),
                receipt: "late".into(),
                now_ms: expired_at,
            },
            OutboxEvent::Reschedule {
                claim: active.clone(),
                available_at_ms: expired_at + 1,
                error: "late retry".into(),
                now_ms: expired_at,
            },
            OutboxEvent::MarkDeliveryUnknown {
                claim: active,
                reason: "late unknown".into(),
                now_ms: expired_at,
            },
        ];
        for event in outcomes {
            assert_eq!(claimed.evolve(event), Err(OutboxError::InvalidTransition));
        }
    }

    #[test]
    fn a_quarantine_needs_a_real_diagnostic() {
        let mut invalid = record();
        invalid.state = OutboxState::Quarantined { reason: " ".into() };
        assert_eq!(invalid.validate(), Err(OutboxError::InvalidPersistedState));
        let mut invalid = record();
        invalid.state = OutboxState::Quarantined {
            reason: "x".repeat(MAX_OUTBOX_DIAGNOSTIC_BYTES + 1),
        };
        assert_eq!(invalid.validate(), Err(OutboxError::InvalidPersistedState));
    }

    #[test]
    fn outbox_errors_render() {
        for error in [
            OutboxError::InvalidProcessId,
            OutboxError::InvalidKey,
            OutboxError::InvalidTopic,
            OutboxError::PayloadTooLarge,
            OutboxError::InvalidTransition,
            OutboxError::InvalidPersistedState,
            OutboxError::CounterInvariant,
            OutboxError::AttemptOverflow,
            OutboxError::RevisionOverflow,
        ] {
            assert!(error.to_string().starts_with("outbox error:"));
        }
    }

    #[test]
    fn an_exhausted_audit_frontier_ends_the_walk() {
        // A delivered record accepts none of the audit events, so its frontier
        // is empty after one round: the bounded walk must stop then.
        let claim = claim("worker", 1);
        let delivered = record()
            .evolve(OutboxEvent::Claim {
                claim: claim.clone(),
                now_ms: 0,
            })
            .unwrap()
            .evolve(OutboxEvent::ConfirmDelivered {
                claim,
                receipt: "ok".into(),
                now_ms: 0,
            })
            .unwrap();
        let successors: Vec<_> = audit_events(&delivered)
            .into_iter()
            .filter_map(|event| delivered.evolve(event).ok())
            .collect();
        assert!(successors.is_empty(), "a terminal record has no successors");
    }

    fn persisted(state: OutboxState, attempt: u32, last_fence: u64) -> OutboxRecord {
        OutboxRecord {
            id: OutboxId {
                process_id: "p".into(),
                key: "event:1".into(),
            },
            topic: "task.completed".into(),
            payload: "{}".into(),
            state,
            attempt,
            last_fence,
            revision: u64::from(attempt),
        }
    }

    #[test]
    fn persisted_claims_must_name_an_owner_and_a_matching_positive_fence() {
        for (state, why) in [
            (
                OutboxState::Claimed(DeliveryClaim {
                    owner: " ".into(),
                    ..claim("worker", 1)
                }),
                "an empty owner",
            ),
            (
                OutboxState::Claimed(DeliveryClaim {
                    owner: "x".repeat(MAX_OUTBOX_OWNER_BYTES + 1),
                    ..claim("worker", 1)
                }),
                "an oversized owner",
            ),
            (
                OutboxState::Claimed(DeliveryClaim {
                    fence: 0,
                    ..claim("worker", 1)
                }),
                "a zero fence",
            ),
            (
                OutboxState::Claimed(DeliveryClaim {
                    lease_until_ms: i64::MIN,
                    ..claim("worker", 1)
                }),
                "an unstorable lease",
            ),
            (
                OutboxState::Claimed(claim("worker", 2)),
                "a fence the counters do not name",
            ),
        ] {
            assert_eq!(
                persisted(state, 1, 1).validate(),
                Err(OutboxError::InvalidPersistedState),
                "{why} must not persist"
            );
        }
        assert_eq!(
            persisted(OutboxState::Claimed(claim("worker", 1)), 1, 1).validate(),
            Ok(())
        );
    }

    #[test]
    fn persisted_delivery_outcomes_need_a_real_diagnostic_and_attempt() {
        for state in [
            OutboxState::DeliveryUnknown { reason: " ".into() },
            OutboxState::Delivered {
                receipt: OutboxReceipt::legacy(String::new()),
            },
            OutboxState::Delivered {
                receipt: OutboxReceipt::legacy("x".repeat(MAX_OUTBOX_DIAGNOSTIC_BYTES + 1)),
            },
        ] {
            assert_eq!(
                persisted(state, 1, 1).validate(),
                Err(OutboxError::InvalidPersistedState)
            );
        }
        assert_eq!(
            persisted(
                OutboxState::Delivered {
                    receipt: "ok".into()
                },
                0,
                0
            )
            .validate(),
            Err(OutboxError::InvalidPersistedState),
            "a delivery without an attempt is impossible"
        );
        assert_eq!(
            persisted(
                OutboxState::DeliveryUnknown {
                    reason: "lost".into()
                },
                1,
                1
            )
            .validate(),
            Ok(())
        );
    }

    fn held() -> OutboxRecord {
        record()
            .evolve(OutboxEvent::Claim {
                claim: claim("a", 1),
                now_ms: 0,
            })
            .unwrap()
    }

    #[test]
    fn a_takeover_needs_an_expired_lease_a_fresh_lease_and_the_next_fence() {
        let held = held();
        let mut unexpired_successor = claim("b", 2);
        unexpired_successor.lease_until_ms = 100;
        assert_eq!(
            held.evolve(OutboxEvent::Claim {
                claim: unexpired_successor,
                now_ms: 100,
            }),
            Err(OutboxError::InvalidTransition),
            "the successor's own lease must outlive the claim instant"
        );
        for (candidate, why) in [
            (
                DeliveryClaim {
                    heartbeat_revision: 1,
                    ..claim("b", 2)
                },
                "a claim that is not fresh",
            ),
            (claim("b", 3), "a skipped fence"),
            (claim(" ", 2), "an empty owner"),
        ] {
            let mut candidate = candidate;
            candidate.lease_until_ms = 200;
            assert_eq!(
                held.clone().evolve(OutboxEvent::Claim {
                    claim: candidate,
                    now_ms: 100,
                }),
                Err(OutboxError::InvalidTransition),
                "{why} must not take the record over"
            );
        }
        let mut successor = claim("b", 2);
        successor.lease_until_ms = 200;
        let taken = held
            .evolve(OutboxEvent::Claim {
                claim: successor.clone(),
                now_ms: 100,
            })
            .unwrap();
        assert_eq!(taken.state, OutboxState::Claimed(successor));
        assert_eq!(taken.attempt, 2);
        assert_eq!(taken.last_fence, 2);
    }

    #[test]
    fn claimed_outcomes_require_the_current_claim_a_live_lease_and_a_diagnostic() {
        let held = held();
        let current = claim("a", 1);
        let stranger = claim("b", 1);
        let confirm = |claim: DeliveryClaim, receipt: &str, now_ms: i64| {
            held.clone().evolve(OutboxEvent::ConfirmDelivered {
                claim,
                receipt: receipt.into(),
                now_ms,
            })
        };
        assert_eq!(
            confirm(stranger.clone(), "ok", 0),
            Err(OutboxError::InvalidTransition)
        );
        assert_eq!(
            confirm(current.clone(), " ", 0),
            Err(OutboxError::InvalidTransition)
        );
        assert_eq!(
            confirm(current.clone(), "ok", 99).unwrap().state,
            OutboxState::Delivered {
                receipt: "ok".into()
            }
        );

        let reschedule = |claim: DeliveryClaim, error: &str| {
            held.clone().evolve(OutboxEvent::Reschedule {
                claim,
                available_at_ms: 200,
                error: error.into(),
                now_ms: 0,
            })
        };
        assert_eq!(
            reschedule(stranger.clone(), "retry"),
            Err(OutboxError::InvalidTransition)
        );
        assert_eq!(
            reschedule(current.clone(), ""),
            Err(OutboxError::InvalidTransition)
        );
        assert_eq!(
            reschedule(current.clone(), "retry").unwrap().state,
            OutboxState::Pending {
                available_at_ms: 200
            }
        );

        let unknown = |claim: DeliveryClaim, reason: &str| {
            held.clone().evolve(OutboxEvent::MarkDeliveryUnknown {
                claim,
                reason: reason.into(),
                now_ms: 0,
            })
        };
        assert_eq!(
            unknown(stranger, "lost"),
            Err(OutboxError::InvalidTransition)
        );
        assert_eq!(
            unknown(current.clone(), " "),
            Err(OutboxError::InvalidTransition)
        );
        assert_eq!(
            unknown(current, "lost").unwrap().state,
            OutboxState::DeliveryUnknown {
                reason: "lost".into()
            }
        );
    }

    #[test]
    fn initial_claims_must_be_fresh_and_fenced_to_the_next_value() {
        for (candidate, why) in [
            (
                DeliveryClaim {
                    heartbeat_revision: 1,
                    ..claim("a", 1)
                },
                "a resumed heartbeat",
            ),
            (claim("a", 2), "a fence beyond the next one"),
        ] {
            assert_eq!(
                record().evolve(OutboxEvent::Claim {
                    claim: candidate,
                    now_ms: 0,
                }),
                Err(OutboxError::InvalidTransition),
                "{why} must not claim a pending record"
            );
        }
    }
}
