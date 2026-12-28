use crate::scheduler::{
    core::commit::aggregate::ProcessSnapshot,
    durable::{
        envelope::{EnvelopeError, ProcessEnvelope},
        snapshot_codec::{HeadPayload, LogChanges, LogPayload, SnapshotCodec, SnapshotCodecError},
    },
};

use std::fmt;

/// The aggregate document family: one small head plus a base snapshot and an
/// append-only log of per-commit records.
///
/// A normal commit encodes only the records it changed (one log entry) and a
/// fresh head; it never rewrites the whole aggregate. The base snapshot is
/// rewritten only when the log reaches its threshold, and the whole family is
/// written in the same atomic guarded batch as the derived indexes.
pub(crate) struct ProcessLogCodec;

impl ProcessLogCodec {
    pub(crate) fn encode_head(head: &HeadPayload) -> Result<Vec<u8>, ProcessDocumentError> {
        let payload = SnapshotCodec::encode_head(head)?;
        ProcessEnvelope::seal(payload).map_err(Into::into)
    }

    #[cfg(test)]
    pub(crate) fn decode_head(bytes: &[u8]) -> Result<HeadPayload, ProcessDocumentError> {
        let envelope = ProcessEnvelope::decode(bytes)?;
        Self::decode_head_payload(&envelope.payload)
    }

    pub(crate) fn decode_head_payload(payload: &[u8]) -> Result<HeadPayload, ProcessDocumentError> {
        SnapshotCodec::decode_head(payload).map_err(Into::into)
    }

    pub(crate) fn encode_base(
        snapshot: &ProcessSnapshot,
        base_seq: u64,
    ) -> Result<Vec<u8>, ProcessDocumentError> {
        let payload = SnapshotCodec::encode_base(snapshot, base_seq)?;
        ProcessEnvelope::seal(payload).map_err(Into::into)
    }

    /// Decode a base payload and the log sequence it covers.
    pub(crate) fn decode_base_payload(
        payload: &[u8],
    ) -> Result<(u64, ProcessSnapshot), ProcessDocumentError> {
        SnapshotCodec::decode_base(payload).map_err(Into::into)
    }

    pub(crate) fn encode_log(
        snapshot: &ProcessSnapshot,
        sequence: u64,
        changes: &LogChanges,
    ) -> Result<Vec<u8>, ProcessDocumentError> {
        let entry = LogPayload::collect(snapshot, sequence, changes)?;
        let payload = SnapshotCodec::encode_log(&entry)?;
        ProcessEnvelope::seal(payload).map_err(Into::into)
    }

    #[cfg(test)]
    pub(crate) fn decode_log(bytes: &[u8]) -> Result<LogPayload, ProcessDocumentError> {
        let envelope = ProcessEnvelope::decode(bytes)?;
        Self::decode_log_payload(&envelope.payload)
    }

    pub(crate) fn decode_log_payload(payload: &[u8]) -> Result<LogPayload, ProcessDocumentError> {
        SnapshotCodec::decode_log(payload).map_err(Into::into)
    }

    /// Rebuild the aggregate from the base snapshot and the ordered log
    /// entries in `[head.base_seq, head.next_seq)`.
    pub(crate) fn assemble(
        base: ProcessSnapshot,
        head: &HeadPayload,
        entries: &[LogPayload],
    ) -> Result<ProcessSnapshot, ProcessDocumentError> {
        if base.process_id != head.process_id {
            return Err(SnapshotCodecError::InvalidLog(format!(
                "base process {:?} does not match head {:?}",
                base.process_id, head.process_id
            ))
            .into());
        }
        let mut snapshot = base;
        snapshot.version = head.version.clone();
        for entry in entries {
            if entry.process_id != head.process_id {
                return Err(SnapshotCodecError::InvalidLog(format!(
                    "log entry {:?} belongs to {:?}, not {:?}",
                    entry.sequence, entry.process_id, head.process_id
                ))
                .into());
            }
            entry.apply_to(&mut snapshot);
        }
        snapshot
            .validate()
            .map_err(SnapshotCodecError::InvalidProcess)?;
        Ok(snapshot)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ProcessDocumentError {
    Envelope(EnvelopeError),
    Snapshot(SnapshotCodecError),
}
impl From<EnvelopeError> for ProcessDocumentError {
    fn from(error: EnvelopeError) -> Self {
        Self::Envelope(error)
    }
}
impl From<SnapshotCodecError> for ProcessDocumentError {
    fn from(error: SnapshotCodecError) -> Self {
        Self::Snapshot(error)
    }
}
impl fmt::Display for ProcessDocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "aggregate document error: {self:?}")
    }
}
impl std::error::Error for ProcessDocumentError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::core::commit::aggregate::TaskSnapshot;
    use crate::scheduler::core::model::model_graph::NodeId;
    use crate::scheduler::core::model::operation::ClaimToken;
    use crate::scheduler::core::model::operation::OperationId;
    use crate::scheduler::core::model::operation::OperationKind;
    use crate::scheduler::core::model::operation::OperationRecord;
    use crate::scheduler::core::model::operation::OperationState;
    use crate::scheduler::core::model::task_graph::TaskId;
    use crate::scheduler::core::model::task_graph::TaskState;
    use crate::scheduler::core::model::transition_plan::ProcessVersion;
    use std::collections::{BTreeMap, HashMap};

    fn snapshot() -> ProcessSnapshot {
        let task = TaskId::new("step", 2).unwrap();
        let operation_id = OperationId {
            process_id: "process".into(),
            task: task.clone(),
            sequence: 7,
        };
        let claim = ClaimToken {
            owner: "runtime-a".into(),
            fence: 11,
            lease_until_ms: 9_000,
            heartbeat_revision: 4,
        };
        ProcessSnapshot {
            process_id: "process".into(),
            version: ProcessVersion {
                graph: 2,
                process: 4,
                operations: 8,
            },
            tasks: HashMap::from([(
                task.clone(),
                TaskSnapshot {
                    model_node: NodeId::parse("model-step").unwrap(),
                    parent: None,
                    predecessors: vec![],
                    state: TaskState::Running,
                    revision: 3,
                },
            )]),
            variables: BTreeMap::from([((task, "payload".into()), "value".into())]),
            operations: HashMap::from([(
                operation_id.clone(),
                OperationRecord {
                    id: operation_id,
                    kind: OperationKind::ExecuteTask,
                    state: OperationState::Claimed(claim),
                    revision: 5,
                },
            )]),
            outbox: HashMap::new(),
        }
    }

    #[test]
    fn base_document_round_trip_crosses_every_validation_layer() {
        let source = snapshot();
        let bytes = ProcessLogCodec::encode_base(&source, 3).unwrap();
        let envelope = ProcessEnvelope::decode(&bytes).unwrap();
        let (base_seq, decoded) = ProcessLogCodec::decode_base_payload(&envelope.payload).unwrap();
        assert_eq!(base_seq, 3);
        assert_eq!(decoded, source);
    }

    /// The single hash on the write path is deterministic: the same snapshot
    /// always seals to the same document, and the header digest it carries is
    /// the digest of the payload it carries.
    #[test]
    fn document_encoding_is_byte_stable() {
        use crate::scheduler::core::commit::aggregate::sha256_hex;

        let source = snapshot();
        let first = ProcessLogCodec::encode_base(&source, 0).unwrap();
        let second = ProcessLogCodec::encode_base(&source, 0).unwrap();
        assert_eq!(first, second);

        let envelope = ProcessEnvelope::decode(&first).unwrap();
        assert_eq!(envelope.payload_digest, sha256_hex(&envelope.payload));
        let (_, decoded) = ProcessLogCodec::decode_base_payload(&envelope.payload).unwrap();
        assert_eq!(decoded, source);
    }

    #[test]
    fn corrupted_envelope_is_not_misreported_as_snapshot_failure() {
        let mut bytes = ProcessLogCodec::encode_head(&HeadPayload {
            process_id: "process".into(),
            version: snapshot().version,
            epoch: 1,
            base_seq: 0,
            next_seq: 0,
        })
        .unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        assert!(matches!(
            ProcessLogCodec::decode_head(&bytes),
            Err(ProcessDocumentError::Envelope(
                EnvelopeError::DigestMismatch { .. }
            ))
        ));
    }

    #[test]
    fn valid_envelope_with_invalid_payload_is_reported_as_snapshot_failure() {
        let bytes = ProcessEnvelope::seal(b"not a snapshot".to_vec()).unwrap();
        assert_eq!(
            ProcessLogCodec::decode_head(&bytes),
            Err(ProcessDocumentError::Snapshot(
                SnapshotCodecError::InvalidMagic
            )),
        );
    }

    fn all_changes(snapshot: &ProcessSnapshot) -> LogChanges {
        LogChanges {
            tasks: snapshot.tasks.keys().cloned().collect(),
            variables: snapshot.variables.keys().cloned().collect(),
            operations: snapshot.operations.keys().cloned().collect(),
            outbox: snapshot.outbox.keys().cloned().collect(),
        }
    }

    /// The document family rebuilds exactly the aggregate: head + base + the
    /// records one commit changed assemble to a value-equal snapshot, and the
    /// log entry decodes through the envelope boundary.
    #[test]
    fn family_round_trip_rebuilds_the_aggregate() {
        let source = snapshot();
        let changes = all_changes(&source);
        let head = ProcessLogCodec::encode_head(&HeadPayload {
            process_id: source.process_id.clone(),
            version: source.version.clone(),
            epoch: 7,
            base_seq: 0,
            next_seq: 1,
        })
        .unwrap();
        let base = ProcessLogCodec::encode_base(&source, 0).unwrap();
        let log = ProcessLogCodec::encode_log(&source, 0, &changes).unwrap();

        let head = ProcessLogCodec::decode_head(&head).unwrap();
        let base_envelope = ProcessEnvelope::decode(&base).unwrap();
        let (base_seq, base) =
            ProcessLogCodec::decode_base_payload(&base_envelope.payload).unwrap();
        assert_eq!(base_seq, 0);
        let entry = ProcessLogCodec::decode_log(&log).unwrap();
        assert_eq!(entry.sequence, 0);
        let assembled = ProcessLogCodec::assemble(base, &head, &[entry]).unwrap();
        assert_eq!(assembled, source);
    }

    /// A document sealed under any other schema version is an unsupported
    /// version, not a payload failure.
    #[test]
    fn readers_reject_unsupported_schema() {
        let mut old_schema = ProcessEnvelope::seal(b"anything".to_vec()).unwrap();
        old_schema[8..10].copy_from_slice(&1u16.to_be_bytes());
        let expected = EnvelopeError::UnsupportedSchema(1);
        assert_eq!(
            ProcessLogCodec::decode_head(&old_schema),
            Err(ProcessDocumentError::Envelope(expected.clone()))
        );
        assert_eq!(
            ProcessLogCodec::decode_log(&old_schema),
            Err(ProcessDocumentError::Envelope(expected))
        );
    }

    /// Assembly refuses a base or a log entry from another aggregate instead
    /// of mixing two processes into one snapshot.
    #[test]
    fn assembly_rejects_documents_from_another_process() {
        let source = snapshot();
        let head = HeadPayload {
            process_id: source.process_id.clone(),
            version: source.version.clone(),
            epoch: 1,
            base_seq: 0,
            next_seq: 1,
        };
        let mut foreign = source.clone();
        foreign.process_id = "foreign".into();
        let error = ProcessLogCodec::assemble(foreign, &head, &[]).unwrap_err();
        assert!(error.to_string().contains("does not match"));

        let entry = LogPayload {
            process_id: "foreign".into(),
            sequence: 0,
            tasks: Vec::new(),
            variables: Vec::new(),
            operations: Vec::new(),
            outbox: Vec::new(),
        };
        let error = ProcessLogCodec::assemble(source.clone(), &head, &[entry]).unwrap_err();
        assert!(error.to_string().contains("belongs to"));
    }

    #[test]
    fn document_error_display_names_the_document() {
        let error = ProcessDocumentError::Snapshot(SnapshotCodecError::InvalidMagic);
        assert!(error.to_string().contains("aggregate document error"));
        assert_eq!(error, SnapshotCodecError::InvalidMagic.into());
        assert_eq!(
            ProcessDocumentError::Envelope(EnvelopeError::TruncatedHeader),
            EnvelopeError::TruncatedHeader.into()
        );
    }

    /// The document-family golden: a head payload, a base snapshot and a
    /// per-commit log entry use the shared snapshot record layout. Freezing
    /// these three framings is deliberate: a format change must update this
    /// test and the CHANGELOG together, not drift silently.
    #[test]
    fn family_wire_format_matches_golden_fingerprint() {
        use crate::scheduler::core::commit::aggregate::sha256_hex;

        let source = snapshot();
        let changes = all_changes(&source);
        let head = ProcessLogCodec::encode_head(&HeadPayload {
            process_id: source.process_id.clone(),
            version: source.version.clone(),
            epoch: 7,
            base_seq: 0,
            next_seq: 1,
        })
        .unwrap();
        let base = ProcessLogCodec::encode_base(&source, 0).unwrap();
        let log = ProcessLogCodec::encode_log(&source, 0, &changes).unwrap();
        assert_eq!(head.len(), 149);
        assert_eq!(
            sha256_hex(&head),
            "0b0c06f9f9f295fd9a97cd9fb97bc251c76c2e680122cc7814f25bb20f471bf6"
        );
        assert_eq!(base.len(), 431);
        assert_eq!(
            sha256_hex(&base),
            "0696f88f8821a655737fe3a6dedd0c2a2a6bbb5349c29225036f96595ccbb649"
        );
        assert_eq!(log.len(), 395);
        assert_eq!(
            sha256_hex(&log),
            "1531ee230b05ca2a4517b9089250ab31e2de2ec0d105615978817d055d3e7157"
        );
    }
}
