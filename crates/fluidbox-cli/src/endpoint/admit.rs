//! The local decision (pure): admit or refuse one operation, shape its result,
//! and write its audit line. Nothing here touches the network.

use chrono::{DateTime, Utc};
use fluidbox_core::device::{admit_operation, DeviceOperation, DeviceResult, MAX_RESULT_BYTES};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use uuid::Uuid;

/// The ids of operations this process has admitted, newest last, bounded so a
/// long-running client cannot grow without limit.
pub struct SeenOps {
    order: VecDeque<Uuid>,
    set: HashSet<Uuid>,
    capacity: usize,
}

impl SeenOps {
    pub fn new(capacity: usize) -> Self {
        Self {
            order: VecDeque::new(),
            set: HashSet::new(),
            capacity: capacity.max(1),
        }
    }

    #[cfg(test)]
    pub fn contains(&self, id: &Uuid) -> bool {
        self.set.contains(id)
    }

    /// Remember `id`; `false` when it was already remembered.
    pub fn insert(&mut self, id: Uuid) -> bool {
        if !self.set.insert(id) {
            return false;
        }
        self.order.push_back(id);
        while self.order.len() > self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.order.len()
    }
}

/// What to do with one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Execute,
    /// `code` is stable (for the audit line); `message` is fixed text that
    /// travels back as the result's error.
    Refuse {
        code: &'static str,
        message: String,
    },
}

/// The whole local decision: the stateless admission check, then replay. An
/// admitted operation is remembered here, so a second delivery of the same id
/// is refused.
pub fn decide(
    op: &DeviceOperation,
    device_id: Uuid,
    enabled: &[String],
    seen: &mut SeenOps,
    now: DateTime<Utc>,
) -> Decision {
    if let Err(r) = admit_operation(op, device_id, enabled, now) {
        return Decision::Refuse {
            code: r.code(),
            message: r.to_string(),
        };
    }
    if !seen.insert(op.operation_id) {
        return Decision::Refuse {
            code: "replayed",
            message: "operation already handled".into(),
        };
    }
    Decision::Execute
}

/// A failed result: refusals and failures alike are REPORTED, never dropped,
/// so the control plane ledgers them.
pub(super) fn failed(operation_id: Uuid, message: &str) -> DeviceResult {
    DeviceResult {
        operation_id,
        ok: false,
        output: None,
        error: Some(message.to_string()),
    }
}

/// Shape a capability's outcome into the result to post and the audit verdict.
/// Output larger than [`MAX_RESULT_BYTES`] is replaced by a failure rather
/// than sent and refused.
pub fn finish(operation_id: Uuid, outcome: Result<Value, ExecFailure>) -> (DeviceResult, String) {
    match outcome {
        Ok(output) => {
            let size = serde_json::to_vec(&output)
                .map(|b| b.len())
                .unwrap_or(usize::MAX);
            if size > MAX_RESULT_BYTES {
                return (
                    failed(operation_id, "result too large"),
                    "failed:too_large".into(),
                );
            }
            (
                DeviceResult {
                    operation_id,
                    ok: true,
                    output: Some(output),
                    error: None,
                },
                "executed".into(),
            )
        }
        Err(f) => (
            failed(operation_id, f.message()),
            format!("failed:{}", f.code()),
        ),
    }
}

/// Why a capability produced no output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecFailure {
    TimedOut,
    Crashed,
    /// The OS statistics call failed, or the tool has no executor.
    Error,
}

impl ExecFailure {
    fn code(&self) -> &'static str {
        match self {
            ExecFailure::TimedOut => "timeout",
            ExecFailure::Crashed => "crashed",
            ExecFailure::Error => "error",
        }
    }

    /// Fixed text: it travels back onto the run timeline.
    fn message(&self) -> &'static str {
        match self {
            ExecFailure::TimedOut => "capability timed out",
            ExecFailure::Crashed => "capability crashed",
            ExecFailure::Error => "capability failed to read the system statistics",
        }
    }
}

/// The tool name as it may appear in a log line: it came off the network, so
/// anything outside the capability charset is masked and the length clipped
/// (no terminal escapes, no forged second line).
fn printable_tool(tool: &str) -> String {
    tool.chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// One audit line per operation. Never the output, never the token.
pub fn audit_line(at: DateTime<Utc>, op: &DeviceOperation, verdict: &str, ms: u128) -> String {
    format!(
        "{} op={} session={} tool={} verdict={verdict} duration_ms={ms}",
        at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        op.operation_id,
        op.session_id,
        printable_tool(&op.tool),
    )
}
