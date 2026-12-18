//! Native Rust executor covering every case in `conformance/validate/` and `conformance/function/`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use agent_comms_core::agent_table::{AgentTableRow, agent_table};
use agent_comms_core::bind_retry::is_addr_in_use;
use agent_comms_core::bridge_pure::{build_action, format_delivery_event, is_actionable_event};
use agent_comms_core::claude_command::is_claude_code_comm;
use agent_comms_core::dashboard_pure::{
    BrowserLocation, DeepLinkRoom, ProjectTreeAgentInput, ProjectTreeRoomInput, UrlSyncState,
    build_project_tree, delivery_event_to_message, has_connected_before, is_served_by_bridge,
    parse_deep_link, parse_input, resolve_parsed_deep_link, room_message_to_display,
    route_parsed_input, should_auto_connect, sync_url,
};
use agent_comms_core::default_command::resolve_default_command;
use agent_comms_core::delegation_policy::{DelegationPolicy, resolve_delegations_remaining};
use agent_comms_core::display_name::{
    format_display_name_utf16, format_names_utf16, short_id_utf16,
};
use agent_comms_core::error_reporting::{
    MeshErrorCause, MeshErrorReporter, describe_mesh_error, format_mesh_error,
};
use agent_comms_core::gossip_extensions::{
    AGENT_SELF_GOSSIP_KEY, DEFAULT_PRESENCE_STALE_AFTER_MS, HOSTED_ROOMS_GOSSIP_KEY,
    PRESENCE_GOSSIP_KEY, PRESENCE_READVERTISE_INTERVAL_MS, RoomForHostedAdvert,
    hosted_room_adverts, summarise_agent_self_advert, summarise_hosted_rooms,
};
use agent_comms_core::machine_list_groups::group_agents_by_machine;
use agent_comms_core::ordering::{compare_code_units_utf16, compare_display_names_utf16};
use agent_comms_core::relay_selection::{SelectRelayInput, select_relay};
use agent_comms_core::request_timeouts::{
    APPROVAL_RESPONSE_GRACE_MS, ROOM_JOIN_APPROVAL_TIMEOUT_MS, ROOM_REQUEST_TIMEOUT_MS,
    manage_request_timeout_ms,
};
use agent_comms_core::room_discovery::{HostedRoomAdvert, is_hosted_room_advert};
use agent_comms_core::room_lookup::{RoomLookupEntry, resolve_room_id};
use agent_comms_core::room_path::{
    dm_room_path, owner_named_room_path, parse_room_path, slug_room_name,
};
use agent_comms_core::room_wire_extensions::{
    InviterAgentExtension, RoomStateExtension, inviter_agent_extension,
    parse_inviter_agent_extension, parse_room_state_extension, room_state_extension,
};
use agent_comms_core::send_outcome::{classify_manage_outcome, describe_refusal};
use agent_comms_core::version_report::{
    PeerVersions, format_listed_agent_versions, handle_query_version,
};
use agent_comms_core::web_access::{
    AuthoriseConfig, AuthoriseRequest, access_cookie_name, access_urls, authorise,
    canonical_address, is_loopback_address, is_wildcard_host, local_web_url, requires_access_token,
    resolve_web_bind_host, tokens_match, wildcard_after_resolve,
};
use agent_comms_types::{
    CommsError, DeliveryEvent, NetworkInterface, RoomMessage, parse_display_name_utf16,
    read as schema_read,
};
use serde_json::{Map, Value, json};
use trilean_json_shape::{PathSegment, Shape, Value as ShapeValue};

use crate::LoadedFile;
use crate::validate;

enum CallOutput {
    Value(Value),
    Undefined,
}

struct Thrown {
    code: Option<String>,
    message: String,
}

impl From<CommsError> for Thrown {
    fn from(err: CommsError) -> Self {
        Self {
            code: Some(err.code),
            message: err.message,
        }
    }
}

fn to_shape_value(val: &Value) -> Result<ShapeValue, String> {
    let text = serde_json::to_string(val).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn shape_to_json(val: &ShapeValue) -> Result<Value, String> {
    let text = val.to_string();
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn decode_f64_arg(val: &Value) -> Result<f64, String> {
    if let Some(n) = val.as_f64() {
        return Ok(n);
    }
    if let Some(tag) = val.get("$number").and_then(Value::as_str) {
        return match tag {
            "Infinity" => Ok(f64::INFINITY),
            "-Infinity" => Ok(f64::NEG_INFINITY),
            "NaN" => Ok(f64::NAN),
            "-0" => Ok(-0.0),
            other => Err(format!("unknown $number encoding {other:?}")),
        };
    }
    Err(format!("expected number or $number object, got {val}"))
}

fn encode_f64_result(n: f64) -> Value {
    if n.is_nan() {
        json!({ "$number": "NaN" })
    } else if n == f64::INFINITY {
        json!({ "$number": "Infinity" })
    } else if n == f64::NEG_INFINITY {
        json!({ "$number": "-Infinity" })
    } else if n == 0.0 && n.is_sign_negative() {
        json!({ "$number": "-0" })
    } else {
        json!(n)
    }
}

fn encode_utf16(units: &[u16]) -> Value {
    match String::from_utf16(units) {
        Ok(s) => Value::String(s),
        Err(_) => json!({ "codeUnits": units }),
    }
}

fn parse_arg<T: serde::de::DeserializeOwned>(val: &Value, label: &str) -> Result<T, String> {
    serde_json::from_value(val.clone()).map_err(|e| format!("{label}: {e}"))
}

fn contains_in_order(haystack: &str, fragments: &[String]) -> bool {
    let mut cursor = 0;
    for fragment in fragments {
        let Some(pos) = haystack[cursor..].find(fragment.as_str()) else {
            return false;
        };
        cursor += pos + fragment.len();
    }
    true
}

fn values_equal(actual: &Value, expected: &Value) -> Result<(), String> {
    match (actual, expected) {
        (Value::Null, Value::Null) => Ok(()),
        (Value::Bool(a), Value::Bool(b)) if a == b => Ok(()),
        (Value::Number(a), Value::Number(b)) => {
            if a == b || a.as_f64() == b.as_f64() {
                Ok(())
            } else {
                Err(format!("expected number {b}, got {a}"))
            }
        }
        (Value::String(a), Value::String(b)) if a == b => Ok(()),
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Err(format!(
                    "expected array len {}, got {} ({actual} vs {expected})",
                    b.len(),
                    a.len()
                ));
            }
            for (idx, (av, bv)) in a.iter().zip(b.iter()).enumerate() {
                values_equal(av, bv).map_err(|e| format!("[{idx}]: {e}"))?;
            }
            Ok(())
        }
        (Value::Object(a), Value::Object(b)) => {
            if a.len() != b.len() {
                return Err(format!(
                    "expected object keys {:?}, got {:?}",
                    b.keys().collect::<Vec<_>>(),
                    a.keys().collect::<Vec<_>>()
                ));
            }
            for (k, bv) in b {
                let av = a.get(k).ok_or_else(|| format!("missing key {k}"))?;
                values_equal(av, bv).map_err(|e| format!(".{k}: {e}"))?;
            }
            Ok(())
        }
        _ => Err(format!("expected {expected}, got {actual}")),
    }
}

fn value_is_subset(actual: &Value, subset: &Value) -> Result<(), String> {
    match (actual, subset) {
        (Value::Object(a), Value::Object(s)) => {
            for (k, sv) in s {
                let av = a.get(k).ok_or_else(|| format!("missing subset key {k}"))?;
                value_is_subset(av, sv).map_err(|e| format!(".{k}: {e}"))?;
            }
            Ok(())
        }
        (Value::Array(a), Value::Array(s)) => {
            if a.len() != s.len() {
                return Err(format!(
                    "expected subset array len {}, got {}",
                    s.len(),
                    a.len()
                ));
            }
            for (idx, (av, sv)) in a.iter().zip(s.iter()).enumerate() {
                value_is_subset(av, sv).map_err(|e| format!("[{idx}]: {e}"))?;
            }
            Ok(())
        }
        _ => values_equal(actual, subset),
    }
}

fn run_validate_case(case: &Value) -> Result<(), String> {
    let schema = case["schema"].as_str().ok_or("missing schema")?;
    let schema_name = match schema {
        "tool-params" => "MCP_TOOL_PARAMS",
        "comms-action" => "CommsActionSchema",
        other => return Err(format!("unknown validate schema {other}")),
    };
    let input = to_shape_value(&case["input"])?;
    let expectation = &case["expect"];
    let want_ok = expectation["ok"].as_bool().ok_or("missing expect.ok")?;
    let res = schema_read(schema_name, &input).ok_or("missing schema in registry")?;
    if want_ok {
        match res {
            Ok(normalised) => {
                if let Some(exp_val) = expectation.get("value") {
                    let act_json = shape_to_json(&normalised)?;
                    values_equal(&act_json, exp_val)?;
                }
                Ok(())
            }
            Err(issues) => Err(format!("expected ok, got issues: {issues:?}")),
        }
    } else {
        match res {
            Ok(val) => Err(format!("expected validation failure, got ok: {val}")),
            Err(issues) => {
                let exp_issues = expectation["issues"]
                    .as_array()
                    .ok_or("missing expect.issues")?;
                let actual_paths: Vec<Vec<Value>> = issues
                    .iter()
                    .map(|issue| {
                        issue
                            .path
                            .iter()
                            .map(|seg| match seg {
                                PathSegment::Key(k) => Value::String(k.clone()),
                                PathSegment::Index(i) => Value::from(*i),
                            })
                            .collect()
                    })
                    .collect();
                let exp_paths: Vec<Vec<Value>> = exp_issues
                    .iter()
                    .map(|i| i["path"].as_array().cloned().unwrap_or_default())
                    .collect();
                if actual_paths != exp_paths {
                    return Err(format!(
                        "issue paths {actual_paths:?} != expected {exp_paths:?}"
                    ));
                }
                for (pos, exp_issue) in exp_issues.iter().enumerate() {
                    if let Some(want_code) = exp_issue.get("code").and_then(Value::as_str) {
                        let got_code = issues[pos].code.as_str();
                        if got_code != want_code {
                            return Err(format!("issue[{pos}].code {got_code:?} != {want_code:?}"));
                        }
                    }
                    if let Some(fragments_val) = exp_issue.get("message").and_then(Value::as_array)
                    {
                        let fragments: Vec<String> = fragments_val
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect();
                        let actual_msg = &issues[pos].message;
                        if !contains_in_order(actual_msg, &fragments) {
                            return Err(format!(
                                "issue[{pos}].message {actual_msg:?} lacks fragments {fragments:?}"
                            ));
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

fn invoke_function(func: &str, args: &[Value]) -> Result<Result<CallOutput, Thrown>, String> {
    let val = |v: Value| Ok(Ok(CallOutput::Value(v)));
    let opt = |opt: Option<Value>| match opt {
        Some(v) => Ok(Ok(CallOutput::Value(v))),
        None => Ok(Ok(CallOutput::Undefined)),
    };
    let thr = |t: Thrown| Ok(Err(t));

    match func {
        "agent-table.agentTable" => {
            let rows: Vec<AgentTableRow> = parse_arg(&args[0], "rows")?;
            let table = agent_table(&rows);
            val(serde_json::to_value(table).map_err(|e| e.to_string())?)
        }
        "bind-retry.retryOnAddrInUse" => {
            let outcomes = args[0].as_array().ok_or("outcomes not array")?;
            let retries = args[1].as_u64().ok_or("retries not u64")? as usize;
            let _delay_ms = args[2].as_u64().ok_or("delayMs not u64")?;
            let mut attempts = 0usize;
            for i in 0..=retries {
                attempts += 1;
                let entry = outcomes
                    .get(i)
                    .or_else(|| outcomes.last())
                    .ok_or("empty scripted outcomes")?;
                if let Some(resolved) = entry.get("resolves") {
                    return val(json!({ "attempts": attempts, "result": resolved }));
                }
                let msg = entry
                    .get("rejects")
                    .and_then(Value::as_str)
                    .ok_or("scripted outcome missing resolves/rejects")?;
                if !is_addr_in_use(None, msg) || i == retries {
                    return val(json!({
                        "attempts": attempts,
                        "error": msg,
                        "rethrownRejection": true,
                    }));
                }
            }
            unreachable!()
        }
        "boot-logic.hasConnectedBefore" => {
            let flag = args[0].as_str();
            val(Value::Bool(has_connected_before(flag)))
        }
        "boot-logic.shouldAutoConnect" => {
            let loc: BrowserLocation = parse_arg(&args[0], "location")?;
            let flag = args[1].as_str();
            val(Value::Bool(should_auto_connect(&loc, flag)))
        }
        "bridge.buildAction" => {
            let shape = to_shape_value(&args[0])?;
            match build_action(&shape) {
                Ok(action) => val(serde_json::to_value(action).map_err(|e| e.to_string())?),
                Err(err) => thr(Thrown {
                    code: None,
                    message: err.to_string(),
                }),
            }
        }
        "bridge.formatDeliveryEvent" => {
            let shape = to_shape_value(&args[0])?;
            let event = DeliveryEvent::from_json(&shape)
                .map_err(|e| format!("DeliveryEvent parse error: {e:?}"))?;
            val(Value::String(format_delivery_event(&event)))
        }
        "bridge.isActionableEvent" => {
            let shape = to_shape_value(&args[0])?;
            let event = DeliveryEvent::from_json(&shape)
                .map_err(|e| format!("DeliveryEvent parse error: {e:?}"))?;
            val(Value::Bool(is_actionable_event(&event)))
        }
        "claude-command.isClaudeCodeComm" => {
            let comm = args[0].as_str().ok_or("comm not string")?;
            val(Value::Bool(is_claude_code_comm(comm)))
        }
        "default-command.resolveDefaultCommand" => {
            let argv: Vec<String> = parse_arg(&args[0], "args")?;
            let tty = args[1].as_bool().ok_or("tty not bool")?;
            val(json!(resolve_default_command(&argv, tty)))
        }
        "delegation-policy.resolveDelegationsRemaining" => {
            let policy: DelegationPolicy = parse_arg(&args[0], "policy")?;
            let capability = args[1].as_str().ok_or("capability not string")?;
            let bearer = args[2].as_str().ok_or("bearer not string")?;
            let requested = if args.len() > 3 && !args[3].is_null() {
                Some(decode_f64_arg(&args[3])?)
            } else {
                None
            };
            match resolve_delegations_remaining(&policy, capability, bearer, requested) {
                Some(n) => val(encode_f64_result(n)),
                None => Ok(Ok(CallOutput::Undefined)),
            }
        }
        "display-name.formatDisplayName" => {
            let obj = args[0].as_object().ok_or("formatDisplayName arg not obj")?;
            let id = validate::decode_text(obj.get("id").ok_or("missing id")?, "id")?;
            let pet = match obj.get("petname").filter(|v| !v.is_null()) {
                Some(v) => Some(validate::decode_text(v, "petname")?),
                None => None,
            };
            let self_name = match obj.get("selfName").filter(|v| !v.is_null()) {
                Some(v) => Some(validate::decode_text(v, "selfName")?),
                None => None,
            };
            let out = format_display_name_utf16(pet.as_deref(), self_name.as_deref(), &id);
            val(encode_utf16(&out))
        }
        "display-name.formatNames" => {
            let obj = args[0].as_object().ok_or("formatNames arg not obj")?;
            let pet = match obj.get("petname").filter(|v| !v.is_null()) {
                Some(v) => Some(validate::decode_text(v, "petname")?),
                None => None,
            };
            let self_name = match obj.get("selfName").filter(|v| !v.is_null()) {
                Some(v) => Some(validate::decode_text(v, "selfName")?),
                None => None,
            };
            let out = format_names_utf16(pet.as_deref(), self_name.as_deref());
            val(encode_utf16(&out))
        }
        "display-name.parseDisplayName" => {
            let raw = validate::decode_text(&args[0], "raw")?;
            opt(parse_display_name_utf16(&raw).map(|u| encode_utf16(&u)))
        }
        "display-name.shortId" => {
            let id = validate::decode_text(&args[0], "id")?;
            val(encode_utf16(&short_id_utf16(&id)))
        }
        "error-reporting.describeMeshError" => {
            let err: MeshErrorCause = parse_arg(&args[0], "err")?;
            opt(describe_mesh_error(&err).and_then(|d| serde_json::to_value(d).ok()))
        }
        "error-reporting.formatMeshError" => {
            let err: MeshErrorCause = parse_arg(&args[0], "err")?;
            val(Value::String(format_mesh_error(&err.display_message())))
        }
        "error-reporting.reportedLines" => {
            let errs: Vec<MeshErrorCause> = parse_arg(&args[0], "errs")?;
            let mut reporter = MeshErrorReporter::new();
            let lines: Vec<String> = errs.iter().filter_map(|e| reporter.report(e)).collect();
            val(json!(lines))
        }
        "gossip-extensions.constants" => val(json!({
            "agentSelfGossipKey": AGENT_SELF_GOSSIP_KEY,
            "defaultPresenceStaleAfterMs": DEFAULT_PRESENCE_STALE_AFTER_MS,
            "hostedRoomsGossipKey": HOSTED_ROOMS_GOSSIP_KEY,
            "presenceGossipKey": PRESENCE_GOSSIP_KEY,
            "presenceReadvertiseIntervalMs": PRESENCE_READVERTISE_INTERVAL_MS,
        })),
        "gossip-extensions.hostedRoomAdverts" => {
            let rooms: Vec<RoomForHostedAdvert> = parse_arg(&args[0], "rooms")?;
            let owner = args[1].as_str().ok_or("owner not string")?;
            let adverts = hosted_room_adverts(&rooms, owner);
            val(serde_json::to_value(adverts).map_err(|e| e.to_string())?)
        }
        "gossip-extensions.summariseHostedRooms" => {
            let shape = to_shape_value(&args[0])?;
            let adverts = Vec::<HostedRoomAdvert>::from_json(&shape)
                .map_err(|e| format!("HostedRoomAdvert parse: {e:?}"))?;
            let summary = summarise_hosted_rooms(&adverts);
            val(serde_json::to_value(summary).map_err(|e| e.to_string())?)
        }
        "gossip-extensions.summariseAgentSelfAdvert" => {
            let map: Map<String, Value> = parse_arg(&args[0], "advert")?;
            match summarise_agent_self_advert(&map) {
                Some(summary) => val(Value::Object(summary)),
                None => Ok(Ok(CallOutput::Undefined)),
            }
        }
        "input.parseInput" => {
            let raw = args[0].as_str().ok_or("raw not string")?;
            let room = args[1].as_str();
            let dm = args[2].as_str();
            val(serde_json::to_value(parse_input(raw, room, dm)).map_err(|e| e.to_string())?)
        }
        "input.routeParsedInput" => {
            let raw = args[0].as_str().ok_or("raw not string")?;
            let room = args[1].as_str();
            let dm = args[2].as_str();
            let parsed = parse_input(raw, room, dm);
            val(serde_json::to_value(route_parsed_input(&parsed)).map_err(|e| e.to_string())?)
        }
        "machine-list-groups.groupAgentsByMachine" => {
            let agents: Vec<String> = parse_arg(&args[0], "agents")?;
            let map: Option<HashMap<String, String>> = if args[1].is_null() {
                None
            } else {
                let pairs: Vec<[String; 2]> = parse_arg(&args[1], "pairs")?;
                Some(pairs.into_iter().map(|[a, m]| (a, m)).collect())
            };
            let own = args[2].as_str();
            let template = args[3].as_str().unwrap_or("{id}");
            let groups = group_agents_by_machine(&agents, map.as_ref(), own, |id| {
                template.replace("{id}", id)
            });
            val(serde_json::to_value(groups).map_err(|e| e.to_string())?)
        }
        "messages.deliveryEventToMessage" => {
            let shape = to_shape_value(&args[0])?;
            let event = DeliveryEvent::from_json(&shape)
                .map_err(|e| format!("DeliveryEvent parse: {e:?}"))?;
            let current_room = args[1].as_str();
            opt(delivery_event_to_message(&event, current_room)
                .and_then(|m| serde_json::to_value(m).ok()))
        }
        "messages.roomMessageToDisplay" => {
            let shape = to_shape_value(&args[0])?;
            let msg =
                RoomMessage::from_json(&shape).map_err(|e| format!("RoomMessage parse: {e:?}"))?;
            val(serde_json::to_value(room_message_to_display(&msg)).map_err(|e| e.to_string())?)
        }
        "ordering.compareCodeUnits" => {
            let a = validate::decode_text(&args[0], "a")?;
            let b = validate::decode_text(&args[1], "b")?;
            val(json!(compare_code_units_utf16(&a, &b)))
        }
        "ordering.compareDisplayNames" => {
            let a = validate::decode_text(&args[0], "a")?;
            let b = validate::decode_text(&args[1], "b")?;
            val(json!(compare_display_names_utf16(&a, &b)))
        }
        "project-tree.buildProjectTree" => {
            let agents: Vec<ProjectTreeAgentInput> = parse_arg(&args[0], "agents")?;
            let rooms: Vec<ProjectTreeRoomInput> = parse_arg(&args[1], "rooms")?;
            val(serde_json::to_value(build_project_tree(&agents, &rooms))
                .map_err(|e| e.to_string())?)
        }
        "relay-selection.selectRelay" => {
            let input: SelectRelayInput = parse_arg(&args[0], "selectRelayInput")?;
            val(serde_json::to_value(select_relay(&input)).map_err(|e| e.to_string())?)
        }
        "request-timeouts.constants" => val(json!({
            "approvalResponseGraceMs": APPROVAL_RESPONSE_GRACE_MS,
            "roomJoinApprovalTimeoutMs": ROOM_JOIN_APPROVAL_TIMEOUT_MS,
            "roomRequestTimeoutMs": ROOM_REQUEST_TIMEOUT_MS,
        })),
        "request-timeouts.manageRequestTimeoutMs" => {
            let verb = args[0]
                .get("params")
                .and_then(|p| p.get("verb"))
                .and_then(Value::as_str);
            let window = decode_f64_arg(&args[1])?;
            val(encode_f64_result(manage_request_timeout_ms(verb, window)))
        }
        "room-discovery.isHostedRoomAdvert" => {
            let shape = to_shape_value(&args[0])?;
            val(Value::Bool(is_hosted_room_advert(&shape)))
        }
        "room-lookup.resolveRoomId" => {
            let rooms: Vec<RoomLookupEntry> = parse_arg(&args[0], "rooms")?;
            let name_or_id = args[1].as_str().ok_or("nameOrId not string")?;
            match resolve_room_id(&rooms, name_or_id) {
                Ok(id) => val(Value::String(id)),
                Err(err) => thr(err.into()),
            }
        }
        "room-path.dmRoomPath" => {
            let a = args[0].as_str().ok_or("a not string")?;
            let b = args[1].as_str().ok_or("b not string")?;
            match dm_room_path(a, b) {
                Ok(path) => val(Value::String(path)),
                Err(err) => thr(err.into()),
            }
        }
        "room-path.ownerNamedRoomPath" => {
            let owner = args[0].as_str().ok_or("owner not string")?;
            let local = args[1].as_str().ok_or("local not string")?;
            match owner_named_room_path(owner, local) {
                Ok(path) => val(Value::String(path)),
                Err(err) => thr(err.into()),
            }
        }
        "room-path.parseRoomPath" => {
            let path = args[0].as_str().ok_or("path not string")?;
            match parse_room_path(path) {
                Ok(parsed) => val(serde_json::to_value(parsed).map_err(|e| e.to_string())?),
                Err(err) => thr(err.into()),
            }
        }
        "room-path.slugRoomName" => {
            let name = args[0].as_str().ok_or("name not string")?;
            match slug_room_name(name) {
                Ok(slug) => val(Value::String(slug)),
                Err(err) => thr(err.into()),
            }
        }
        "room-wire-extensions.inviterAgentExtension" => {
            let ext: InviterAgentExtension = parse_arg(&args[0], "inviter")?;
            val(Value::Object(inviter_agent_extension(&ext)))
        }
        "room-wire-extensions.parseInviterAgentExtension" => {
            opt(parse_inviter_agent_extension(&args[0])
                .map(serde_json::to_value)
                .transpose()
                .map_err(|e| e.to_string())?)
        }
        "room-wire-extensions.parseRoomStateExtension" => opt(parse_room_state_extension(&args[0])
            .map(serde_json::to_value)
            .transpose()
            .map_err(|e| e.to_string())?),
        "room-wire-extensions.roomStateExtension" => {
            let room: Option<RoomStateExtension> = if args[0].is_null() {
                None
            } else {
                Some(parse_arg(&args[0], "room")?)
            };
            val(Value::Object(room_state_extension(room.as_ref())))
        }
        "send-outcome.classifyManageOutcome" => {
            let obj = args[0].as_object().ok_or("outcome not object")?;
            let result = obj.get("result").and_then(Value::as_str).unwrap_or("");
            let code = obj.get("code").and_then(Value::as_str);
            let message = obj.get("message").and_then(Value::as_str);
            val(
                serde_json::to_value(classify_manage_outcome(result, code, message))
                    .map_err(|e| e.to_string())?,
            )
        }
        "send-outcome.describeRefusal" => {
            let obj = args[0].as_object().ok_or("refusal not object")?;
            let code = obj.get("code").and_then(Value::as_str).unwrap_or("");
            let message = obj.get("message").and_then(Value::as_str);
            val(Value::String(describe_refusal(code, message)))
        }
        "served-by-bridge.isServedByBridge" => {
            let loc: BrowserLocation = parse_arg(&args[0], "location")?;
            val(Value::Bool(is_served_by_bridge(&loc)))
        }
        "url-sync.parseDeepLink" => {
            let search = args[0].as_str().ok_or("search not string")?;
            opt(parse_deep_link(search).and_then(|d| serde_json::to_value(d).ok()))
        }
        "url-sync.resolveParsedDeepLink" => {
            let search = args[0].as_str().ok_or("search not string")?;
            let rooms: Vec<DeepLinkRoom> = parse_arg(&args[1], "rooms")?;
            opt(resolve_parsed_deep_link(search, &rooms).and_then(|r| serde_json::to_value(r).ok()))
        }
        "url-sync.syncedUrls" => {
            let state: UrlSyncState = parse_arg(&args[0], "state")?;
            val(json!([sync_url(&state)]))
        }
        "version-report-actions.formatListedAgentVersions" => {
            let versions: PeerVersions = parse_arg(&args[0], "versions")?;
            let _peer = args[1].as_str().ok_or("peer not string")?;
            val(Value::String(format_listed_agent_versions(&versions)))
        }
        "version-report-actions.handleQueryVersion" => {
            let obj = args[0].as_object().ok_or("store not object")?;
            let action = args[1].as_object().ok_or("action not object")?;
            let device = action.get("device").and_then(Value::as_str).unwrap_or("");
            let outcome = obj.get("queryVersion").map(|qv| {
                if let Some(ver) = qv.get("version").and_then(Value::as_str) {
                    Ok(ver)
                } else {
                    Err(qv.get("error").and_then(Value::as_str).unwrap_or("error"))
                }
            });
            val(serde_json::to_value(handle_query_version(outcome, device))
                .map_err(|e| e.to_string())?)
        }
        "web-access.accessCookieName" => {
            let port = args[0].as_u64().ok_or("port not integer")? as u16;
            val(Value::String(access_cookie_name(port)))
        }
        "web-access.accessUrls" => {
            let cfg: AuthoriseConfig = parse_arg(&args[0], "cfg")?;
            let ifaces: Vec<NetworkInterface> = parse_arg(&args[1], "interfaces")?;
            val(json!(access_urls(&cfg, &ifaces)))
        }
        "web-access.authorise" => {
            let cfg: AuthoriseConfig = parse_arg(&args[0], "cfg")?;
            let req: AuthoriseRequest = parse_arg(&args[1], "req")?;
            val(serde_json::to_value(authorise(&cfg, &req)).map_err(|e| e.to_string())?)
        }
        "web-access.canonicalAddress" => {
            let addr = args[0].as_str().ok_or("addr not string")?;
            val(Value::String(canonical_address(addr)))
        }
        "web-access.isLoopbackAddress" => {
            let addr = args[0].as_str().ok_or("addr not string")?;
            val(Value::Bool(is_loopback_address(addr)))
        }
        "web-access.isWildcardHost" => {
            let host = args[0].as_str().ok_or("host not string")?;
            val(Value::Bool(is_wildcard_host(host)))
        }
        "web-access.localWebUrl" => {
            let host = args[0].as_str().ok_or("host not string")?;
            let port = args[1].as_u64().ok_or("port not integer")? as u16;
            val(Value::String(local_web_url(host, port)))
        }
        "web-access.requiresAccessToken" => {
            let host = args[0].as_str().ok_or("host not string")?;
            val(Value::Bool(requires_access_token(host)))
        }
        "web-access.resolveWebBindHost" => {
            let explicit = args[0].as_str();
            let env: HashMap<String, String> = parse_arg(&args[1], "env")?;
            match resolve_web_bind_host(explicit, &env) {
                Ok(host) => val(Value::String(host)),
                Err(err) => thr(err.into()),
            }
        }
        "web-access.tokensMatch" => {
            let a = args[0].as_str().ok_or("a not string")?;
            let b = args[1].as_str().ok_or("b not string")?;
            val(Value::Bool(tokens_match(a, b)))
        }
        "web-access.wildcardAfterResolve" => {
            let host = args[0].as_str().ok_or("host not string")?;
            val(serde_json::to_value(wildcard_after_resolve(host)).map_err(|e| e.to_string())?)
        }
        other => Err(format!("unmapped function {other}")),
    }
}

fn run_function_case(case: &Value) -> Result<(), String> {
    let func = case["function"].as_str().ok_or("missing function")?;
    let args = case["args"].as_array().ok_or("missing args")?;
    let outcome = invoke_function(func, args)?;

    if let Some(throws) = case.get("throws") {
        let err = match outcome {
            Ok(_) => return Err(format!("{func}: expected throw, returned success")),
            Err(err) => err,
        };
        if let Some(want_code) = throws.get("code").and_then(Value::as_str)
            && err.code.as_deref() != Some(want_code)
        {
            return Err(format!(
                "{func}: error code {:?} != {want_code:?}",
                err.code
            ));
        }
        if let Some(fragments) = throws.get("message").and_then(Value::as_array) {
            let frags: Vec<String> = fragments
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            if !contains_in_order(&err.message, &frags) {
                return Err(format!(
                    "{func}: error message {:?} lacks fragments {frags:?}",
                    err.message
                ));
            }
        }
        return Ok(());
    }

    let ok_val = match outcome {
        Ok(val) => val,
        Err(err) => return Err(format!("{func}: unexpected throw: {}", err.message)),
    };

    if case.get("expectUndefined").and_then(Value::as_bool) == Some(true) {
        return match ok_val {
            CallOutput::Undefined => Ok(()),
            CallOutput::Value(v) => Err(format!("{func}: expected undefined, got {v}")),
        };
    }

    let actual = match ok_val {
        CallOutput::Value(v) => v,
        CallOutput::Undefined => return Err(format!("{func}: unexpected undefined result")),
    };

    if let Some(subset) = case.get("expectSubset") {
        return value_is_subset(&actual, subset);
    }

    if let Some(expect) = case.get("expect") {
        return values_equal(&actual, expect);
    }

    Err(format!("{func}: case lacks assertion key"))
}

/// Executes every non-`skip: rust` case across all loaded files of the real corpus, updating `file.executed`.
pub fn run_files(root: &Path, files: &mut [LoadedFile], failures: &mut Vec<String>) {
    for file in files {
        let skip_set: HashSet<&str> = file.rust_skip_ids.iter().map(String::as_str).collect();
        let doc = match crate::read_json(&root.join(&file.name)) {
            Ok(val) => val,
            Err(err) => {
                failures.push(err);
                continue;
            }
        };
        let Some(cases) = doc["cases"].as_array() else {
            failures.push(format!("{}: cases is not an array", file.name));
            continue;
        };
        for case in cases {
            let id = case["id"].as_str().unwrap_or("<unknown>");
            if skip_set.contains(id) {
                continue;
            }
            file.executed += 1;
            let result = match case["kind"].as_str() {
                Some("validate") => run_validate_case(case),
                Some("function") => run_function_case(case),
                other => Err(format!("unknown case kind {other:?}")),
            };
            if let Err(err) = result {
                failures.push(format!("{}#{id}: {err}", file.name));
            }
        }
    }
}
