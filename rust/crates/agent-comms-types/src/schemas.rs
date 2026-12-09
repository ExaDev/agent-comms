//! Central schema registry, validation, JSON Schema emission, and TypeScript declaration generation.

use std::sync::OnceLock;

use trilean_json_shape::{
    Definitions, Draft, Issue, Kind, PathSegment, SchemaOptions, Shape, ShapeDef, Value, check,
    json_schema, normalise, schema_definitions, typescript_declarations,
};

use crate::actions::CommsAction;
use crate::entities::{
    AgentIdentity, AgentStatus, ConnectionCode, DeliveryEvent, DmMessage, MeshVisibility,
    MessageDelivery, Room, RoomMember, RoomMessage, RoomType, StreamingBehavior,
    TransientSendFailure, Visibility,
};
use crate::errors::SchemaIssue;
use crate::iso_timestamp::is_iso_timestamp;
use crate::tool_params::{ToolAction, ToolParams, ToolStatus};
use crate::wire::{MeshMessage, MeshStatePatch, PeerInfo, SerialisedState};

/// Description of one schema exported by the package.
#[derive(Clone, Copy, Debug)]
pub struct Schema {
    pub name: &'static str,
    pub type_name: &'static str,
    pub is_tool_params: bool,
}

pub const SCHEMAS: &[Schema] = &[
    Schema {
        name: "MeshVisibility",
        type_name: "MeshVisibility",
        is_tool_params: false,
    },
    Schema {
        name: "Visibility",
        type_name: "Visibility",
        is_tool_params: false,
    },
    Schema {
        name: "AgentStatus",
        type_name: "AgentStatus",
        is_tool_params: false,
    },
    Schema {
        name: "RoomType",
        type_name: "RoomType",
        is_tool_params: false,
    },
    Schema {
        name: "StreamingBehavior",
        type_name: "StreamingBehavior",
        is_tool_params: false,
    },
    Schema {
        name: "TransientSendFailureSchema",
        type_name: "TransientSendFailure",
        is_tool_params: false,
    },
    Schema {
        name: "ToolAction",
        type_name: "ToolAction",
        is_tool_params: false,
    },
    Schema {
        name: "ToolStatus",
        type_name: "ToolStatus",
        is_tool_params: false,
    },
    Schema {
        name: "AgentIdentitySchema",
        type_name: "AgentIdentity",
        is_tool_params: false,
    },
    Schema {
        name: "RoomSchema",
        type_name: "Room",
        is_tool_params: false,
    },
    Schema {
        name: "RoomMessageSchema",
        type_name: "RoomMessage",
        is_tool_params: false,
    },
    Schema {
        name: "DmMessageSchema",
        type_name: "DmMessage",
        is_tool_params: false,
    },
    Schema {
        name: "MessageDeliverySchema",
        type_name: "MessageDelivery",
        is_tool_params: false,
    },
    Schema {
        name: "RoomMemberSchema",
        type_name: "RoomMember",
        is_tool_params: false,
    },
    Schema {
        name: "DeliveryEventSchema",
        type_name: "DeliveryEvent",
        is_tool_params: false,
    },
    Schema {
        name: "ConnectionCodeSchema",
        type_name: "ConnectionCode",
        is_tool_params: false,
    },
    Schema {
        name: "CommsActionSchema",
        type_name: "CommsAction",
        is_tool_params: false,
    },
    Schema {
        name: "MCP_TOOL_PARAMS",
        type_name: "ToolParams",
        is_tool_params: true,
    },
    Schema {
        name: "PeerInfoSchema",
        type_name: "PeerInfo",
        is_tool_params: false,
    },
    Schema {
        name: "SerialisedStateSchema",
        type_name: "SerialisedState",
        is_tool_params: false,
    },
    Schema {
        name: "MeshStatePatchSchema",
        type_name: "MeshStatePatch",
        is_tool_params: false,
    },
    Schema {
        name: "MeshMessageSchema",
        type_name: "MeshMessage",
        is_tool_params: false,
    },
];

struct Registry {
    definitions: Definitions,
    shapes: Vec<ShapeDef>,
}

#[derive(Shape)]
#[allow(dead_code)]
struct Everything {
    mesh_visibility: MeshVisibility,
    visibility: Visibility,
    agent_status: AgentStatus,
    room_type: RoomType,
    streaming_behavior: StreamingBehavior,
    transient_send_failure: TransientSendFailure,
    tool_action: ToolAction,
    tool_status: ToolStatus,
    agent_identity: AgentIdentity,
    room: Room,
    room_message: RoomMessage,
    dm_message: DmMessage,
    message_delivery: MessageDelivery,
    room_member: RoomMember,
    delivery_event: DeliveryEvent,
    connection_code: ConnectionCode,
    comms_action: CommsAction,
    tool_params: ToolParams,
    peer_info: PeerInfo,
    serialised_state: SerialisedState,
    mesh_state_patch: MeshStatePatch,
    mesh_message: MeshMessage,
}

fn close_and_strip(shape: &mut ShapeDef) {
    match &mut shape.kind {
        Kind::Object(object) if object.additional.is_none() => {
            object.closed = true;
            object.strips = true;
            for field in &mut object.fields {
                close_and_strip(&mut field.shape);
            }
        }
        Kind::Object(object) => {
            for field in &mut object.fields {
                close_and_strip(&mut field.shape);
            }
            if let Some(additional) = &mut object.additional {
                close_and_strip(additional);
            }
        }
        Kind::Array { prefix, items, .. } => {
            prefix.iter_mut().for_each(close_and_strip);
            close_and_strip(items);
        }
        Kind::Map { values, .. } => close_and_strip(values),
        Kind::OneOf(shapes) | Kind::AllOf(shapes) => {
            shapes.iter_mut().for_each(close_and_strip);
        }
        Kind::Tagged { variants, .. } => {
            variants
                .iter_mut()
                .for_each(|(_, variant)| close_and_strip(variant));
        }
        Kind::Not(inner) => close_and_strip(inner),
        Kind::Any
        | Kind::Null
        | Kind::Bool
        | Kind::ConstBool(_)
        | Kind::ConstString(_)
        | Kind::Enum(_)
        | Kind::String { .. }
        | Kind::Integer { .. }
        | Kind::Number { .. }
        | Kind::Ref(_) => {}
    }
}

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        // Match Zod z.object(...): unknown keys are accepted during check and stripped during normalise,
        // and emitted TypeScript types carry no `[key: string]: unknown` index signature.
        let base = Definitions::of::<Everything>().without("Everything");
        let _ = &base;
        let mut rebuilt = trilean_json_shape::Registry::default();
        for (name, shape) in base.iter() {
            let (static_name, id): (&'static str, std::any::TypeId) = match name {
                "MeshVisibility" => ("MeshVisibility", std::any::TypeId::of::<MeshVisibility>()),
                "Visibility" => ("Visibility", std::any::TypeId::of::<Visibility>()),
                "AgentStatus" => ("AgentStatus", std::any::TypeId::of::<AgentStatus>()),
                "RoomType" => ("RoomType", std::any::TypeId::of::<RoomType>()),
                "StreamingBehavior" => (
                    "StreamingBehavior",
                    std::any::TypeId::of::<StreamingBehavior>(),
                ),
                "TransientSendFailure" => (
                    "TransientSendFailure",
                    std::any::TypeId::of::<TransientSendFailure>(),
                ),
                "ToolAction" => ("ToolAction", std::any::TypeId::of::<ToolAction>()),
                "ToolStatus" => ("ToolStatus", std::any::TypeId::of::<ToolStatus>()),
                "AgentIdentity" => ("AgentIdentity", std::any::TypeId::of::<AgentIdentity>()),
                "Room" => ("Room", std::any::TypeId::of::<Room>()),
                "RoomMessage" => ("RoomMessage", std::any::TypeId::of::<RoomMessage>()),
                "DmMessage" => ("DmMessage", std::any::TypeId::of::<DmMessage>()),
                "MessageDelivery" => ("MessageDelivery", std::any::TypeId::of::<MessageDelivery>()),
                "RoomMember" => ("RoomMember", std::any::TypeId::of::<RoomMember>()),
                "DeliveryEvent" => ("DeliveryEvent", std::any::TypeId::of::<DeliveryEvent>()),
                "ConnectionCode" => ("ConnectionCode", std::any::TypeId::of::<ConnectionCode>()),
                "CommsAction" => ("CommsAction", std::any::TypeId::of::<CommsAction>()),
                "ToolParams" => ("ToolParams", std::any::TypeId::of::<ToolParams>()),
                "PeerInfo" => ("PeerInfo", std::any::TypeId::of::<PeerInfo>()),
                "SerialisedState" => ("SerialisedState", std::any::TypeId::of::<SerialisedState>()),
                "MeshStatePatch" => ("MeshStatePatch", std::any::TypeId::of::<MeshStatePatch>()),
                "MeshMessage" => ("MeshMessage", std::any::TypeId::of::<MeshMessage>()),
                _ => unreachable!("unexpected type in Definitions: {name}"),
            };
            if rebuilt.reserve(static_name, id, static_name) {
                let mut cloned = shape.clone();
                close_and_strip(&mut cloned);
                rebuilt.define(static_name, cloned);
            }
        }
        let definitions = rebuilt.into_definitions();
        let shapes = SCHEMAS
            .iter()
            .map(|schema| ShapeDef::new(Kind::Ref(schema.type_name.to_owned())))
            .collect();
        Registry {
            definitions,
            shapes,
        }
    })
}

fn find(name: &str) -> Option<(usize, &'static Schema)> {
    SCHEMAS
        .iter()
        .enumerate()
        .find(|(_, schema)| schema.name == name)
}

fn map_issue(schema: &Schema, issue: &Issue) -> SchemaIssue {
    let message = &issue.message;
    let is_action_field = schema.path_is_key(&issue.path, "action") && issue.path.len() == 1;
    let code = if schema.is_tool_params {
        if message.starts_with("expected one of ")
            || (is_action_field && message == "missing the required property")
        {
            "invalid_value"
        } else {
            "invalid_type"
        }
    } else if message.starts_with("expected one of ")
        || message == "expected a string naming the kind"
        || message == "matches none of the alternatives"
    {
        "invalid_union"
    } else {
        "invalid_type"
    };
    SchemaIssue {
        path: issue.path.clone(),
        code: code.to_owned(),
        message: message.clone(),
    }
}

trait SchemaPathExt {
    fn path_is_key(&self, path: &[PathSegment], key: &str) -> bool;
}

impl SchemaPathExt for Schema {
    fn path_is_key(&self, path: &[PathSegment], key: &str) -> bool {
        path.first()
            .is_some_and(|segment| matches!(segment, PathSegment::Key(found) if found == key))
    }
}

/// Validates and normalises `value` under schema `name`. Returns `None` when `name` is unknown.
#[must_use]
pub fn read(name: &str, value: &Value) -> Option<Result<Value, Vec<SchemaIssue>>> {
    let (index, schema) = find(name)?;
    let registry = registry();
    let shape = &registry.shapes[index];
    let raw_issues = check(&registry.definitions, shape, value);
    let mut issues: Vec<SchemaIssue> = raw_issues
        .iter()
        .map(|issue| map_issue(schema, issue))
        .collect();

    if schema.type_name == "ConnectionCode"
        && let Some(expires_at) = value.get("expiresAt").and_then(Value::as_str)
        && !is_iso_timestamp(expires_at)
    {
        issues.push(SchemaIssue {
            path: vec![PathSegment::Key("expiresAt".to_owned())],
            code: "custom".to_owned(),
            message: "must be an ISO 8601 timestamp".to_owned(),
        });
    } else if schema.type_name == "CommsAction"
        && value.get("action").and_then(Value::as_str) == Some("gateway_redeem_connection_code")
        && let Some(expires_at) = value.get("expiresAt").and_then(Value::as_str)
        && !is_iso_timestamp(expires_at)
    {
        issues.push(SchemaIssue {
            path: vec![PathSegment::Key("expiresAt".to_owned())],
            code: "custom".to_owned(),
            message: "must be an ISO 8601 timestamp".to_owned(),
        });
    }

    if !issues.is_empty() {
        return Some(Err(issues));
    }

    Some(Ok(normalise(&registry.definitions, shape, value)))
}

/// Parses and validates `value` into a concrete typed Rust struct `T`.
///
/// # Errors
///
/// Returns every validation/deserialisation issue with path and stable issue code.
pub fn parse_typed<T: Shape>(schema_name: &str, value: &Value) -> Result<T, Vec<SchemaIssue>> {
    match read(schema_name, value) {
        Some(Ok(normalised)) => T::from_json(&normalised).map_err(|issues| {
            issues
                .0
                .into_iter()
                .map(|issue| SchemaIssue {
                    path: issue.path,
                    code: "invalid_type".to_owned(),
                    message: issue.message,
                })
                .collect()
        }),
        Some(Err(issues)) => Err(issues),
        None => Err(vec![SchemaIssue {
            path: Vec::new(),
            code: "custom".to_owned(),
            message: format!("no schema is exported under the name {schema_name}"),
        }]),
    }
}

/// The JSON Schema of schema `name` using `#/$defs/<name>` pointers (without top-level `$schema`/`$defs`).
#[must_use]
pub fn json_schema_of(name: &str) -> Option<Value> {
    let (_, schema) = find(name)?;
    let registry = registry();
    let root = registry.definitions.get(schema.type_name)?;
    let document = json_schema(
        root,
        schema.type_name,
        &registry.definitions,
        &SchemaOptions {
            draft: Draft::Draft2020_12,
            id: None,
            title: None,
        },
    );
    Some(match document {
        Value::Object(pairs) => Value::Object(
            pairs
                .into_iter()
                .filter(|(key, _)| key != "$schema" && key != "$defs")
                .collect(),
        ),
        other => other,
    })
}

/// The complete `$defs` block referenced by [`json_schema_of`].
#[must_use]
pub fn definitions_schema() -> Value {
    let registry = registry();
    Value::Object(schema_definitions(
        &registry.definitions,
        Draft::Draft2020_12,
        "#/$defs",
    ))
}

/// Enumeration lists exported alongside schemas (e.g. `TOOL_ACTIONS`, `COMMS_ACTION_VARIANTS`).
#[must_use]
pub fn enumerations() -> Vec<(&'static str, &'static str, Vec<String>)> {
    let options = |name: &str| options_of(name).unwrap_or_default();
    let tags = |name: &str| tags_of(name).unwrap_or_default();
    vec![
        (
            "MESH_VISIBILITIES",
            "MeshVisibility",
            options("MeshVisibility"),
        ),
        ("VISIBILITIES", "Visibility", options("Visibility")),
        ("AGENT_STATUSES", "AgentStatus", options("AgentStatus")),
        ("ROOM_TYPES", "RoomType", options("RoomType")),
        (
            "STREAMING_BEHAVIORS",
            "StreamingBehavior",
            options("StreamingBehavior"),
        ),
        ("TOOL_ACTIONS", "ToolAction", options("ToolAction")),
        (
            "COMMS_ACTION_VARIANTS",
            "CommsAction[\"action\"]",
            tags("CommsAction"),
        ),
    ]
}

/// Returns the string members for an enum schema, if it is one.
#[must_use]
pub fn options_of(name: &str) -> Option<Vec<String>> {
    let (_, schema) = find(name)?;
    let definition = registry().definitions.get(schema.type_name)?;
    match &definition.kind {
        Kind::Enum(options) => Some(options.clone()),
        _ => None,
    }
}

/// Returns the tag strings of a tagged union definition in declaration order.
#[must_use]
pub fn tags_of(type_name: &str) -> Option<Vec<String>> {
    match &registry().definitions.get(type_name)?.kind {
        Kind::Tagged { variants, .. } => {
            Some(variants.iter().map(|(tag, _)| tag.clone()).collect())
        }
        _ => None,
    }
}

/// Full TypeScript type declarations for all registered types, plus `AgentId`, `RoomId`, and `NetworkInterface`.
#[must_use]
pub fn typescript() -> String {
    let registry = registry();
    let mut text = String::from(
        "export type AgentId = string;\nexport type RoomId = string;\n\nexport interface NetworkInterface {\n  name: string;\n  address: string;\n  family: \"IPv4\" | \"IPv6\";\n  internal: boolean;\n}\n\n",
    );
    let raw = typescript_declarations(&registry.definitions);
    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.contains("?: ")
            && let Some(prefix) = trimmed.strip_suffix(';')
            && !prefix.ends_with("| undefined")
        {
            text.push_str(prefix);
            text.push_str(" | undefined;\n");
            continue;
        }
        text.push_str(line);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{enumerations, json_schema_of, read, typescript};
    use serde_json::json;
    use trilean_json_shape::{PathSegment, Value};

    fn to_shape_value(v: serde_json::Value) -> Value {
        serde_json::from_value(v).expect("convert to shape value")
    }

    #[test]
    fn schema_has_41_tool_param_fields_and_4_descriptions() {
        let doc = json_schema_of("MCP_TOOL_PARAMS").expect("MCP_TOOL_PARAMS");
        let props = doc
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties");
        assert_eq!(props.len(), 41);
        let described: Vec<&str> = props
            .iter()
            .filter_map(|(k, v)| v.get("description").map(|_| k.as_str()))
            .collect();
        assert_eq!(
            described,
            vec!["code", "publicKey", "signature", "fingerprint"]
        );
    }

    #[test]
    fn action_enum_matches_between_tool_params_and_comms_action() {
        let enums = enumerations();
        let (_, _, mut tool_actions) = enums
            .iter()
            .find(|(n, _, _)| *n == "TOOL_ACTIONS")
            .unwrap()
            .clone();
        let (_, _, mut comms_variants) = enums
            .iter()
            .find(|(n, _, _)| *n == "COMMS_ACTION_VARIANTS")
            .unwrap()
            .clone();
        tool_actions.sort();
        comms_variants.sort();
        assert_eq!(tool_actions, comms_variants);
    }

    #[test]
    fn refuses_bad_connection_code_expiry() {
        let bad = to_shape_value(json!({
            "code": "c",
            "expiresAt": "soon",
            "deviceId": "d"
        }));
        let err = read("ConnectionCodeSchema", &bad).unwrap().unwrap_err();
        assert_eq!(err[0].path, vec![PathSegment::Key("expiresAt".to_owned())]);
        assert_eq!(err[0].code, "custom");
    }

    #[test]
    fn typescript_declarations_do_not_contain_index_signature_or_disallowed_types() {
        let ts = typescript();
        assert!(!ts.contains("[key: string]: unknown;"));
        assert!(ts.contains("export type AgentIdentity = "));
        assert!(ts.contains("export type ToolParams = "));
        assert!(ts.contains("export interface NetworkInterface"));
    }
}
