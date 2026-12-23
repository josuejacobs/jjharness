//! Asynchronous broker for parking tool approval requests until resolved or cancelled.

use std::collections::HashMap;
use std::sync::Mutex;

use harness_protocol::{ApprovalDecision, ProtocolError, ProtocolResult, RequestId};
use tokio::sync::oneshot;

/// Coordinates pending human-in-the-loop approval requests across any transport.
///
/// Parking approvals in an internal `oneshot` map keeps the agent loop decoupled from
/// whether the answer arrives over in-process channels, a Unix socket, or an HTTP POST.
#[derive(Debug, Default)]
pub struct ApprovalBroker {
    pending: Mutex<HashMap<RequestId, oneshot::Sender<ApprovalDecision>>>,
}

impl ApprovalBroker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new pending approval request and return the receiver awaited by the loop.
    pub fn register(&self, request_id: RequestId) -> oneshot::Receiver<ApprovalDecision> {
        let (tx, rx) = oneshot::channel();
        let mut map = self.pending.lock().expect("approval broker mutex poisoned");
        map.insert(request_id, tx);
        rx
    }

    /// Resolve a pending approval request, unblocking the waiting tool call.
    pub fn resolve(&self, request_id: &str, decision: ApprovalDecision) -> ProtocolResult<()> {
        let tx = {
            let mut map = self.pending.lock().expect("approval broker mutex poisoned");
            map.remove(request_id)
        };

        match tx {
            Some(sender) => sender
                .send(decision)
                .map_err(|_| ProtocolError::ApprovalNotFound(request_id.to_string())),
            None => Err(ProtocolError::ApprovalNotFound(request_id.to_string())),
        }
    }

    /// Remove a pending approval if the turn was cancelled before the user replied.
    pub fn cancel(&self, request_id: &str) {
        let mut map = self.pending.lock().expect("approval broker mutex poisoned");
        map.remove(request_id);
    }

    /// Number of currently parked approval requests.
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .expect("approval broker mutex poisoned")
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn register_and_resolve_approval() {
        let broker = ApprovalBroker::new();
        let rx = broker.register("req-1".into());
        assert_eq!(broker.pending_count(), 1);

        broker
            .resolve("req-1", ApprovalDecision::AllowOnce)
            .expect("resolve");
        assert_eq!(broker.pending_count(), 0);
        assert_eq!(rx.await.unwrap(), ApprovalDecision::AllowOnce);
    }

    #[test]
    fn unknown_approval_returns_error() {
        let broker = ApprovalBroker::new();
        let err = broker
            .resolve("missing", ApprovalDecision::AllowOnce)
            .unwrap_err();
        assert!(matches!(err, ProtocolError::ApprovalNotFound(_)));
    }
}
