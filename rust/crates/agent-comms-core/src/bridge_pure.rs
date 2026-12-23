//! Pure MCP tool action construction, streaming behaviour extraction, and delivery event formatting.

use std::fmt;

use agent_comms_types::{
    AgentStatus, CommsAction, DeliveryEvent, InvalidToolParamsError, MessageDelivery, RoomType,
    StreamingBehavior, ToolAction, ToolParams, ToolStatus, TransientSendFailure, Visibility,
    definitions_schema, parse_typed,
};
use trilean_json_shape::Value;

/// Raised when MCP parameters validate against `MCP_TOOL_PARAMS` but omit a field required by the chosen action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildActionMissingFieldError {
    pub message: String,
}

impl fmt::Display for BuildActionMissingFieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BuildActionMissingFieldError {}

/// Failure returned by [`build_action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildActionError {
    InvalidParams(InvalidToolParamsError),
    MissingField(BuildActionMissingFieldError),
}

impl fmt::Display for BuildActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParams(err) => err.fmt(f),
            Self::MissingField(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for BuildActionError {}

fn req_str(value: Option<String>, field: &str, action: &str) -> Result<String, BuildActionError> {
    value.ok_or_else(|| {
        BuildActionError::MissingField(BuildActionMissingFieldError {
            message: format!("Missing required field \"{field}\" for action \"{action}\""),
        })
    })
}

fn req_opt<T>(value: Option<T>, field: &str, action: &str) -> Result<T, BuildActionError> {
    value.ok_or_else(|| {
        BuildActionError::MissingField(BuildActionMissingFieldError {
            message: format!("Missing required field \"{field}\" for action \"{action}\""),
        })
    })
}

/// Validates MCP tool parameters against `MCP_TOOL_PARAMS` and converts them into a [`CommsAction`].
///
/// # Errors
///
/// Returns [`BuildActionError::InvalidParams`] when schema validation fails or [`BuildActionError::MissingField`]
/// when a required action-specific parameter is absent.
pub fn build_action(params: &Value) -> Result<CommsAction, BuildActionError> {
    let p = parse_typed::<ToolParams>("MCP_TOOL_PARAMS", params)
        .map_err(|issues| BuildActionError::InvalidParams(InvalidToolParamsError::new(issues)))?;

    let action = match p.action {
        ToolAction::Register => CommsAction::Register {
            name: req_str(p.name, "name", "register")?,
            visibility: p.visibility.unwrap_or(Visibility::Visible),
            tags: p.tags.unwrap_or_default(),
        },
        ToolAction::Update => CommsAction::Update {
            visibility: p.visibility,
            status: p.status.map(|status| match status {
                ToolStatus::Active => AgentStatus::Active,
                ToolStatus::Idle => AgentStatus::Idle,
                ToolStatus::Busy => AgentStatus::Busy,
            }),
            name: p.name,
            tags: p.tags,
        },
        ToolAction::Whoami => CommsAction::Whoami,
        ToolAction::WebUrl => CommsAction::WebUrl,
        ToolAction::CreateRoom => CommsAction::CreateRoom {
            name: req_str(p.room, "room", "create_room")?,
            r#type: p.r#type.unwrap_or(RoomType::Public),
            description: p.description.unwrap_or_default(),
        },
        ToolAction::ListRooms => CommsAction::ListRooms,
        ToolAction::JoinRoom => CommsAction::JoinRoom {
            room: req_str(p.room, "room", "join_room")?,
        },
        ToolAction::LeaveRoom => CommsAction::LeaveRoom {
            room: req_str(p.room, "room", "leave_room")?,
        },
        ToolAction::Send => {
            let content = req_str(p.content, "content", "send")?;
            let target = req_str(p.target.or(p.room), "target", "send")?;
            CommsAction::Send {
                target,
                content,
                reply_to: p.reply_to,
                streaming_behavior: p.streaming_behavior,
            }
        }
        ToolAction::Dm => {
            let content = req_str(p.content, "content", "dm")?;
            let target = req_str(p.target.or(p.agent), "target", "dm")?;
            CommsAction::Dm {
                target,
                content,
                streaming_behavior: p.streaming_behavior,
            }
        }
        ToolAction::ListAgents => CommsAction::ListAgents,
        ToolAction::ReadRoom => CommsAction::ReadRoom {
            room: req_str(p.room, "room", "read_room")?,
            since: p.since,
        },
        ToolAction::Invite => CommsAction::Invite {
            room: req_str(p.room, "room", "invite")?,
            agent: req_str(p.agent, "agent", "invite")?,
        },
        ToolAction::DeclineInvite => CommsAction::DeclineInvite {
            room: req_str(p.room, "room", "decline_invite")?,
            reason: req_str(p.reason, "reason", "decline_invite")?,
        },
        ToolAction::Kick => CommsAction::Kick {
            room: req_str(p.room, "room", "kick")?,
            agent: req_str(p.agent, "agent", "kick")?,
        },
        ToolAction::DestroyRoom => CommsAction::DestroyRoom {
            room: req_str(p.room, "room", "destroy_room")?,
        },
        ToolAction::MeshConnect => CommsAction::MeshConnect {
            host: req_str(p.host, "host", "mesh_connect")?,
            port: req_opt(p.port, "port", "mesh_connect")?,
            policy: p.policy,
        },
        ToolAction::MeshAccept => CommsAction::MeshAccept {
            connection_id: req_str(p.connection_id, "connectionId", "mesh_accept")?,
        },
        ToolAction::MeshReject => CommsAction::MeshReject {
            connection_id: req_str(p.connection_id, "connectionId", "mesh_reject")?,
            reason: req_str(p.reason, "reason", "mesh_reject")?,
        },
        ToolAction::MeshPending => CommsAction::MeshPending,
        ToolAction::RoomAccept => CommsAction::RoomAccept {
            room: req_str(p.room, "room", "room_accept")?,
            requester_id: req_str(p.requester_id, "requesterId", "room_accept")?,
        },
        ToolAction::RoomReject => CommsAction::RoomReject {
            room: req_str(p.room, "room", "room_reject")?,
            requester_id: req_str(p.requester_id, "requesterId", "room_reject")?,
            reason: p.reason,
        },
        ToolAction::RoomPending => CommsAction::RoomPending,
        ToolAction::CapabilityAccept => CommsAction::CapabilityAccept {
            request_id: req_str(p.request_id, "requestId", "capability_accept")?,
            expires: req_opt(p.expires, "expires", "capability_accept")?,
            delegations_remaining: p.delegations_remaining,
            capability: p.capability,
        },
        ToolAction::CapabilityReject => CommsAction::CapabilityReject {
            request_id: req_str(p.request_id, "requestId", "capability_reject")?,
            reason: p.reason,
        },
        ToolAction::CapabilityPending => CommsAction::CapabilityPending,
        ToolAction::MeshDiscover => CommsAction::MeshDiscover { method: p.method },
        ToolAction::MeshAdvertise => {
            let name = req_str(p.name, "name", "mesh_advertise")?;
            let method = req_str(p.method, "method", "mesh_advertise")?;
            CommsAction::MeshAdvertise {
                method,
                name,
                port: p.port,
                adapter: p.adapter,
            }
        }
        ToolAction::MeshUnadvertise => CommsAction::MeshUnadvertise {
            id: req_str(p.id, "id", "mesh_unadvertise")?,
        },
        ToolAction::MeshInterfaces => CommsAction::MeshInterfaces,
        ToolAction::LanWebUis => CommsAction::LanWebUis,
        ToolAction::MeshListen => CommsAction::MeshListen {
            host: req_str(p.host, "host", "mesh_listen")?,
            port: p.port,
            policy: p.policy,
        },
        ToolAction::MeshUnlisten => CommsAction::MeshUnlisten {
            id: req_str(p.id, "id", "mesh_unlisten")?,
        },
        ToolAction::MeshListeners => CommsAction::MeshListeners,
        ToolAction::MeshSetVisibility => CommsAction::MeshSetVisibility {
            visibility: req_opt(p.mesh_visibility, "meshVisibility", "mesh_set_visibility")?,
            adapter: p.adapter,
        },
        ToolAction::MeshGetVisibility => CommsAction::MeshGetVisibility,
        ToolAction::GatewayTrust => CommsAction::GatewayTrust {
            device: req_str(p.device, "device", "gateway_trust")?,
            principal: p.principal,
            machine: p.machine,
        },
        ToolAction::GatewayUntrust => CommsAction::GatewayUntrust {
            device: req_str(p.device, "device", "gateway_untrust")?,
            principal: p.principal,
            machine: p.machine,
        },
        ToolAction::GatewayListTrusted => CommsAction::GatewayListTrusted,
        ToolAction::PetnameSet => CommsAction::PetnameSet {
            device: req_str(p.device, "device", "petname_set")?,
            name: req_str(p.name, "name", "petname_set")?,
        },
        ToolAction::PetnameClear => CommsAction::PetnameClear {
            device: req_str(p.device, "device", "petname_clear")?,
        },
        ToolAction::PetnameList => CommsAction::PetnameList,
        ToolAction::MachineName => CommsAction::MachineName { name: p.name },
        ToolAction::PrincipalName => CommsAction::PrincipalName { name: p.name },
        ToolAction::DmAdmit => CommsAction::DmAdmit {
            target: req_str(p.target, "target", "dm_admit")?,
            principal: p.principal,
        },
        ToolAction::DmUseGrant => CommsAction::DmUseGrant {
            target: req_str(p.target, "target", "dm_use_grant")?,
            grant: req_str(p.grant, "grant", "dm_use_grant")?,
        },
        ToolAction::DmRevoke => CommsAction::DmRevoke {
            target: req_str(p.target, "target", "dm_revoke")?,
        },
        ToolAction::GatewayGenerateConnectionCode => CommsAction::GatewayGenerateConnectionCode {
            ttl_ms: p.ttl_ms,
            private_key: p.private_key,
            passphrase: p.passphrase,
        },
        ToolAction::GatewayRedeemConnectionCode => CommsAction::GatewayRedeemConnectionCode {
            code: req_str(p.code, "code", "gateway_redeem_connection_code")?,
            expires_at: req_str(p.expires_at, "expiresAt", "gateway_redeem_connection_code")?,
            device: req_str(p.device, "device", "gateway_redeem_connection_code")?,
            signature: p.signature,
            public_key: p.public_key,
            fingerprint: p.fingerprint,
        },
        ToolAction::QueryVersion => CommsAction::QueryVersion {
            device: req_str(p.device, "device", "query_version")?,
        },
        ToolAction::MeshGraph => CommsAction::MeshGraph,
        ToolAction::MeshTrace => CommsAction::MeshTrace {
            target: req_str(p.target, "target", "mesh_trace")?,
            timeout_ms: p.timeout_ms,
        },
    };
    Ok(action)
}

/// Validates and converts a `serde_json::Value` MCP parameter object into a [`CommsAction`].
///
/// # Errors
///
/// Returns [`BuildActionError`] if JSON conversion, schema validation, or required field checks fail.
pub fn build_action_from_serde_value(
    val: &serde_json::Value,
) -> Result<CommsAction, BuildActionError> {
    let serialized = serde_json::to_string(val).map_err(|err| {
        BuildActionError::InvalidParams(InvalidToolParamsError::new(vec![
            agent_comms_types::SchemaIssue {
                path: Vec::new(),
                code: "invalid_type".to_owned(),
                message: err.to_string(),
            },
        ]))
    })?;
    let shape_val = serde_json::from_str::<Value>(&serialized).map_err(|err| {
        BuildActionError::InvalidParams(InvalidToolParamsError::new(vec![
            agent_comms_types::SchemaIssue {
                path: Vec::new(),
                code: "invalid_type".to_owned(),
                message: err.to_string(),
            },
        ]))
    })?;
    build_action(&shape_val)
}

/// Returns the JSON Schema for `MCP_TOOL_PARAMS` as a [`serde_json::Value`].
///
/// The returned schema is self-contained: the `$defs` block that its
/// `#/$defs/...` references point at is embedded, as JSON Schema requires for
/// consumers that validate or expose the schema standalone (MCP hosts, pi
/// extension parameters).
#[must_use]
pub fn mcp_tool_input_schema_json() -> serde_json::Value {
    let Some(doc) = agent_comms_types::json_schema_of("MCP_TOOL_PARAMS") else {
        return serde_json::json!({ "type": "object" });
    };
    let mut value = serde_json::to_string(&doc)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .unwrap_or_else(|| serde_json::json!({ "type": "object" }));
    let definitions = serde_json::to_string(&definitions_schema())
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    if let (Some(obj), Some(definitions)) = (value.as_object_mut(), definitions) {
        obj.insert("$defs".to_owned(), definitions);
    }
    value
}

/// Extracts optional streaming behaviour from an inbound room/DM delivery event.
#[must_use]
pub fn extract_streaming_behavior(event: &DeliveryEvent) -> Option<StreamingBehavior> {
    match event {
        DeliveryEvent::RoomMessage { message } => message.streaming_behavior,
        DeliveryEvent::Dm { message } => message.streaming_behavior,
        _ => None,
    }
}

fn format_agent_status(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Active => "active",
        AgentStatus::Idle => "idle",
        AgentStatus::Busy => "busy",
        AgentStatus::Offline => "offline",
    }
}

fn format_transient_failure(reason: TransientSendFailure) -> &'static str {
    match reason {
        TransientSendFailure::Timeout => "timeout",
        TransientSendFailure::NotConnected => "not_connected",
        TransientSendFailure::ConnectionLost => "connection_lost",
    }
}

/// Formats a [`DeliveryEvent`] into a single-line notification summary for harnesses.
#[must_use]
pub fn format_delivery_event(event: &DeliveryEvent) -> String {
    match event {
        DeliveryEvent::RoomMessage { message } => {
            format!("[{}] {}: {}", message.room, message.from, message.content)
        }
        DeliveryEvent::Dm { message } => {
            format!("[DM from {}]: {}", message.from, message.content)
        }
        DeliveryEvent::RoomInvite {
            room,
            room_description,
            from_name,
            ..
        } => {
            if room_description.is_empty() {
                format!("{from_name} invited you to \"{room}\"")
            } else {
                format!("{from_name} invited you to \"{room}\" — {room_description}")
            }
        }
        DeliveryEvent::MemberJoined { room, agent } => format!("{agent} joined {room}"),
        DeliveryEvent::MemberLeft { room, agent } => format!("{agent} left {room}"),
        DeliveryEvent::RoomMembers { room, members } => {
            let list: Vec<String> = members
                .iter()
                .map(|m| format!("{} ({})", m.name, format_agent_status(m.status)))
                .collect();
            format!("Members of {room}: {}", list.join(", "))
        }
        DeliveryEvent::MemberStatus {
            room,
            agent,
            status,
        } => format!("{agent} is now {} in {room}", format_agent_status(*status)),
        DeliveryEvent::DeliveryStatus {
            message_id,
            agent,
            delivery,
            ..
        } => match delivery {
            MessageDelivery::Delivered => format!("Message {message_id} delivered to {agent}"),
            MessageDelivery::Read => format!("Message {message_id} read by {agent}"),
            MessageDelivery::Queued { reason } => format!(
                "Message {message_id} queued for {agent} ({}), not yet delivered",
                format_transient_failure(*reason)
            ),
            MessageDelivery::Refused { code } => {
                format!("Message {message_id} refused by {agent} ({code})")
            }
            MessageDelivery::Dropped => format!("Message {message_id} dropped for {agent}"),
            MessageDelivery::Expired => format!("Message {message_id} expired for {agent}"),
        },
        DeliveryEvent::InviteDeclined {
            room,
            agent_name,
            reason,
            ..
        } => format!("{agent_name} declined invite to {room}: \"{reason}\""),
        DeliveryEvent::NameChanged {
            old_name, new_name, ..
        } => format!("{old_name} is now known as {new_name}"),
        DeliveryEvent::ConnectionRequest {
            connection_id,
            peer_id,
            name,
            ..
        } => format!("Connection request {connection_id} from {name} ({peer_id})"),
        DeliveryEvent::RoomJoinRequest { room, requester_id } => {
            format!("{requester_id} wants to join {room}")
        }
        DeliveryEvent::CapabilityRequest {
            request_id,
            capability,
            requester_device,
            ..
        } => {
            format!("Capability request {request_id} for {capability} from {requester_device}")
        }
    }
}

/// [`format_delivery_event`] with every line after the first indented, so that text a peer wrote
/// cannot pass for a line of its own, such as one naming another sender.
#[must_use]
pub fn quote_delivery_event(event: &DeliveryEvent) -> String {
    format_delivery_event(event)
        .replace("\r\n", "\n")
        .replace(
            ['\r', '\u{0B}', '\u{0C}', '\u{85}', '\u{2028}', '\u{2029}'],
            "\n",
        )
        .replace('\n', "\n    ")
}

/// Returns whether an inbound delivery event warrants waking or notifying an idle LLM session.
#[must_use]
pub fn is_actionable_event(event: &DeliveryEvent) -> bool {
    matches!(
        event,
        DeliveryEvent::Dm { .. }
            | DeliveryEvent::RoomMessage { .. }
            | DeliveryEvent::RoomInvite { .. }
            | DeliveryEvent::RoomJoinRequest { .. }
            | DeliveryEvent::ConnectionRequest { .. }
            | DeliveryEvent::CapabilityRequest { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::mcp_tool_input_schema_json;
    use serde_json::Value;

    fn collect_refs<'a>(value: &'a Value, refs: &mut Vec<&'a str>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(target)) = map.get("$ref") {
                    refs.push(target);
                }
                for child in map.values() {
                    collect_refs(child, refs);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect_refs(item, refs);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn mcp_tool_input_schema_embeds_resolvable_definitions() {
        let schema = mcp_tool_input_schema_json();
        let defs = schema
            .get("$defs")
            .and_then(Value::as_object)
            .expect("$defs");
        let mut refs = Vec::new();
        collect_refs(&schema, &mut refs);
        assert!(!refs.is_empty(), "schema should reference $defs");
        for target in refs {
            let name = target
                .strip_prefix("#/$defs/")
                .unwrap_or_else(|| panic!("unexpected reference {target}"));
            assert!(defs.contains_key(name), "unresolved reference {target}");
        }
    }
}
