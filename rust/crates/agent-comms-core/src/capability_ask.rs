//! Generic capability-request admission state machine (`#165`, `#510`).
//!
//! Tracks held incoming capability requests pending a human decision, generates `capability_request`
//! delivery events, removes timed-out requests so late accept/reject calls fail with
//! `NOT_PENDING`, and resolves accept/reject into explicit decision plans.

use agent_comms_types::{CODE_NOT_PENDING, CommsError, DeliveryEvent};

use crate::host::{Host, HostError};
use crate::nanoid::{DEFAULT_NANOID_SIZE, nanoid};

/// Public summary of an awaiting capability request returned by `list_pending`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingCapabilityRequestInfo {
    pub request_id: String,
    pub capability: String,
    pub scope_kind: String,
    pub scope_path: Option<String>,
    pub requester_device: String,
}

/// Parameters accepted when granting a pending capability request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcceptCapabilityOptions {
    pub expires: u64,
    pub delegations_remaining: Option<u64>,
    pub capability: Option<String>,
}

/// Resolved decision emitted when a pending ask is accepted or rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityDecisionPlan {
    Accept {
        capability: String,
        expires: u64,
        delegations_remaining: Option<u64>,
    },
    Reject {
        reason: Option<String>,
    },
}

#[derive(Clone, Debug)]
struct PendingEntry {
    request_id: String,
    capability: String,
    scope_kind: String,
    scope_path: Option<String>,
    requester_device: String,
}

/// Insertion-ordered state of open capability requests.
#[derive(Clone, Debug, Default)]
pub struct CapabilityAskState {
    pending: Vec<PendingEntry>,
}

impl CapabilityAskState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a newly received valid capability request and returns `(request_id, delivery_event)`.
    ///
    /// # Errors
    ///
    /// Propagates host RNG errors when minting a `nanoid`.
    pub fn register(
        &mut self,
        host: &dyn Host,
        capability: &str,
        scope_kind: &str,
        scope_path: Option<String>,
        requester_device_hex: &str,
    ) -> Result<(String, DeliveryEvent), HostError> {
        let request_id = nanoid(host, DEFAULT_NANOID_SIZE)?;
        self.pending.push(PendingEntry {
            request_id: request_id.clone(),
            capability: capability.to_owned(),
            scope_kind: scope_kind.to_owned(),
            scope_path: scope_path.clone(),
            requester_device: requester_device_hex.to_owned(),
        });
        let event = DeliveryEvent::CapabilityRequest {
            request_id: request_id.clone(),
            capability: capability.to_owned(),
            scope_kind: scope_kind.to_owned(),
            scope_path,
            requester_device: requester_device_hex.to_owned(),
        };
        Ok((request_id, event))
    }

    /// Drops `request_id` when its wire-mesh timeout fires. Returns `true` if it was still pending.
    pub fn expire(&mut self, request_id: &str) -> bool {
        if let Some(pos) = self
            .pending
            .iter()
            .position(|entry| entry.request_id == request_id)
        {
            self.pending.remove(pos);
            return true;
        }
        false
    }

    #[must_use]
    pub fn list_pending(&self) -> Vec<PendingCapabilityRequestInfo> {
        self.pending
            .iter()
            .map(|entry| PendingCapabilityRequestInfo {
                request_id: entry.request_id.clone(),
                capability: entry.capability.clone(),
                scope_kind: entry.scope_kind.clone(),
                scope_path: entry.scope_path.clone(),
                requester_device: entry.requester_device.clone(),
            })
            .collect()
    }

    /// Consumes a pending ask and returns the [`CapabilityDecisionPlan::Accept`] parameters.
    ///
    /// # Errors
    ///
    /// Returns `CommsError` with `CODE_NOT_PENDING` if `request_id` is absent or expired.
    pub fn take_accept(
        &mut self,
        request_id: &str,
        options: AcceptCapabilityOptions,
    ) -> Result<CapabilityDecisionPlan, CommsError> {
        let entry = self.take_entry(request_id)?;
        Ok(CapabilityDecisionPlan::Accept {
            capability: options.capability.unwrap_or(entry.capability),
            expires: options.expires,
            delegations_remaining: options.delegations_remaining,
        })
    }

    /// Consumes a pending ask and returns [`CapabilityDecisionPlan::Reject`].
    ///
    /// # Errors
    ///
    /// Returns `CommsError` with `CODE_NOT_PENDING` if `request_id` is absent or expired.
    pub fn take_reject(
        &mut self,
        request_id: &str,
        reason: Option<String>,
    ) -> Result<CapabilityDecisionPlan, CommsError> {
        let _ = self.take_entry(request_id)?;
        Ok(CapabilityDecisionPlan::Reject { reason })
    }

    fn take_entry(&mut self, request_id: &str) -> Result<PendingEntry, CommsError> {
        let Some(pos) = self
            .pending
            .iter()
            .position(|entry| entry.request_id == request_id)
        else {
            return Err(CommsError::new(
                format!("No pending capability request {request_id}"),
                CODE_NOT_PENDING,
            ));
        };
        Ok(self.pending.remove(pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    #[test]
    fn registers_lists_accepts_rejects_and_expires_requests() {
        let host = MemoryHost::new("/home/u", "host-a", 1);
        let mut state = CapabilityAskState::new();

        let (id1, ev1) = state
            .register(&host, "dm:send", "user", None, "aa")
            .unwrap();
        assert_eq!(
            ev1,
            DeliveryEvent::CapabilityRequest {
                request_id: id1.clone(),
                capability: "dm:send".to_owned(),
                scope_kind: "user".to_owned(),
                scope_path: None,
                requester_device: "aa".to_owned(),
            }
        );

        let (id2, ev2) = state
            .register(
                &host,
                "room:member",
                "room",
                Some("abc/general".to_owned()),
                "bb",
            )
            .unwrap();
        assert_eq!(
            ev2,
            DeliveryEvent::CapabilityRequest {
                request_id: id2.clone(),
                capability: "room:member".to_owned(),
                scope_kind: "room".to_owned(),
                scope_path: Some("abc/general".to_owned()),
                requester_device: "bb".to_owned(),
            }
        );

        assert_eq!(state.list_pending().len(), 2);

        // Narrower capability override on accept.
        let plan = state
            .take_accept(
                &id1,
                AcceptCapabilityOptions {
                    expires: 1234,
                    delegations_remaining: Some(1),
                    capability: Some("dm:send-narrow".to_owned()),
                },
            )
            .unwrap();
        assert_eq!(
            plan,
            CapabilityDecisionPlan::Accept {
                capability: "dm:send-narrow".to_owned(),
                expires: 1234,
                delegations_remaining: Some(1),
            }
        );

        // Reject removes pending request.
        assert_eq!(
            state
                .take_reject(&id2, Some("not right now".to_owned()))
                .unwrap(),
            CapabilityDecisionPlan::Reject {
                reason: Some("not right now".to_owned()),
            }
        );
        assert!(state.list_pending().is_empty());

        // Expiry removes request and subsequent accept/reject fails with NOT_PENDING.
        let (id3, _) = state
            .register(&host, "dm:send", "user", None, "cc")
            .unwrap();
        assert!(state.expire(&id3));
        assert!(!state.expire(&id3));
        let err = state
            .take_accept(
                &id3,
                AcceptCapabilityOptions {
                    expires: 99,
                    delegations_remaining: None,
                    capability: None,
                },
            )
            .unwrap_err();
        assert_eq!(err.code, CODE_NOT_PENDING);
        assert_eq!(err.message, format!("No pending capability request {id3}"));
        let rej_err = state.take_reject(&id3, None).unwrap_err();
        assert_eq!(rej_err.code, CODE_NOT_PENDING);
    }
}
