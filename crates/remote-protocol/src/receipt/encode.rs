use super::*;
use serde_json::json;

impl OutputChunk {
    /// The receipt encoder checks byte limits and cursor correlation against
    /// the originating request before any output is released.
    pub fn new(
        stdout: String,
        stderr: String,
        truncated: bool,
        next_cursor: Option<LegacyCursor>,
    ) -> Self {
        Self {
            stdout,
            stderr,
            truncated,
            next_cursor,
        }
    }
}

impl NodeReply {
    /// Derive the wire identity from the original request. Use the same
    /// validation as the gateway decoder for the complete outbound frame.
    pub fn encode_for(
        request: &LegacyRequest,
        observation: &NodeObservation,
    ) -> Result<Vec<u8>, ProtocolError> {
        let mut fields = match observation {
            NodeObservation::Start(start) => match start {
                StartObservation::Accepted => json!({"status":"accepted"}),
                StartObservation::Rejected(reason) => {
                    json!({"status":"rejected","reason":match reason {
                        StartRejection::CapacityExhausted=>"capacity_exhausted",
                        StartRejection::CapacityOrAdmission=>"capacity_or_admission",
                    }})
                }
                StartObservation::UncertainWorkerReadiness => {
                    json!({"status":"rejected","failure_stage":"worker_readiness"})
                }
            },
            NodeObservation::Cancel(cancel) => json!({"status":match cancel {
                CancelObservation::Requested=>"cancel_requested",
                CancelObservation::Terminal(state)=>JobState::Terminal(*state).wire_name(),
            }}),
            NodeObservation::Result(result) => {
                if let ResultObservation::Active { output, .. }
                | ResultObservation::Terminal { output, .. } = result
                    && (output.stdout().len() > 3 * MAX_LEGACY_OUTPUT_CHUNK_BYTES
                        || output.stderr().len() > MAX_LEGACY_OUTPUT_CHUNK_BYTES)
                {
                    return Err(ProtocolError::InvalidOutput);
                }
                result_fields(result)
            }
        };
        fields["node"] = json!(request.node().as_str());
        fields["request_id"] = json!(request.request_id().to_string());
        if let Some(profile) = request.operation().binding() {
            fields["profile_version"] = json!(profile.version().number());
            fields["runtime_seconds"] = json!(profile.runtime_seconds());
            if profile.version() == ProfileWireVersion::RuntimeAndMemory {
                fields["memory_max_bytes"] = json!(profile.memory_bytes().get());
            }
        }
        let frame = serde_json::to_vec(&fields).map_err(|_| ProtocolError::InvalidReceipt)?;
        let decoded = Self::decode_for(request, &frame)?;
        if decoded.observation() != observation {
            return Err(ProtocolError::InvalidReceipt);
        }
        Ok(frame)
    }
}

fn result_fields(result: &ResultObservation) -> Value {
    fn available(
        status: JobState,
        output: &OutputChunk,
        exit_code: Option<i32>,
        started: Option<&Timestamp>,
        finished: Option<&Timestamp>,
    ) -> Value {
        json!({"schema":1,"status":status.wire_name(),"stdout":output.stdout(),
            "stderr":output.stderr(),"truncated":output.truncated(),
            "cursor":output.next_cursor().map(|c|c.get().to_string()),"exit_code":exit_code,
            "started_at":started.map(Timestamp::as_str),"finished_at":finished.map(Timestamp::as_str)})
    }
    match result {
        ResultObservation::Active {
            state,
            output,
            started_at,
            progress,
        } => {
            let mut fields = available(
                JobState::Active(*state),
                output,
                None,
                started_at.as_ref(),
                None,
            );
            if let Some(progress) = progress {
                fields["progress"] = json!({"resume_cursor":progress.resume_cursor.get(),
                    "available_bytes":progress.available_bytes.get(),"cancel_requested":progress.cancel_requested});
            }
            fields
        }
        ResultObservation::Terminal {
            state,
            output,
            exit_code,
            started_at,
            finished_at,
        } => available(
            JobState::Terminal(*state),
            output,
            *exit_code,
            started_at.as_ref(),
            finished_at.as_ref(),
        ),
        ResultObservation::Expired { state } => {
            json!({"schema":1,"status":JobState::Terminal(*state).wire_name(),
            "stdout":"","stderr":"","truncated":true,"cursor":null,"exit_code":null,"started_at":null,
            "finished_at":null,"result_available":false,"reason":"result_expired"})
        }
    }
}
