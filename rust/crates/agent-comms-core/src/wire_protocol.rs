//! Wire protocol framing constants, message buffering, command envelopes, and state normalisation.

use serde_json::{Map, Value};
use trilean_json_shape::Value as ShapeValue;

use agent_comms_types::{MeshMessage, parse_typed};

/// Wire-mesh capability domain for agent-comms traffic.
pub const DOMAIN: &str = "exadev.io/agent-comms-v1";
/// Command verb carrying an agent-comms mesh frame.
pub const FRAME_VERB: &str = "exadev.io/agent-comms-v1:frame";
/// Command scope kind covering all frames on the agent-comms mesh.
pub const FRAME_SCOPE_KIND: &str = "agent-comms-mesh";
/// Current wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

fn to_shape_value(value: &Value) -> Result<ShapeValue, serde_json::Error> {
    serde_json::from_value(value.clone())
}

/// Returns the capability scope JSON object `{ "kind": "agent-comms-mesh" }`.
#[must_use]
pub fn frame_scope() -> Value {
    let mut map = Map::new();
    map.insert(
        "kind".to_owned(),
        Value::String(FRAME_SCOPE_KIND.to_owned()),
    );
    Value::Object(map)
}

/// Wraps a `MeshMessage` into a wire-mesh command object.
#[must_use]
pub fn build_command(payload: &MeshMessage) -> Value {
    let mut map = Map::new();
    map.insert("verb".to_owned(), Value::String(FRAME_VERB.to_owned()));
    map.insert("scope".to_owned(), frame_scope());
    map.insert(
        "params".to_owned(),
        serde_json::to_value(payload).unwrap_or(Value::Null),
    );
    Value::Object(map)
}

/// Encodes a `MeshMessage` as a single newline-delimited JSON line.
///
/// # Errors
///
/// Returns `serde_json::Error` if serialisation fails.
pub fn encode_line(msg: &MeshMessage) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(msg)?;
    line.push('\n');
    Ok(line)
}

/// Returns whether a JSON value has the wire shape of a mesh message (an object with a string `method` field), deliberately looser than strict [`MeshMessage`] validation for forward compatibility with newer builds.
#[must_use]
pub fn is_mesh_message(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|obj| obj.get("method"))
        .is_some_and(Value::is_string)
}

/// Extracts and validates a [`MeshMessage`] from a wire-mesh command envelope.
#[must_use]
pub fn extract_message(command: &Value) -> Option<MeshMessage> {
    let obj = command.as_object()?;
    if obj.get("verb").and_then(Value::as_str) != Some(FRAME_VERB) {
        return None;
    }
    let params = obj.get("params")?;
    let shape_val = to_shape_value(params).ok()?;
    parse_typed::<MeshMessage>("MeshMessageSchema", &shape_val).ok()
}

/// Fills missing top-level collections (`{}`) and missing `version: 1` fields in state sync snapshots.
pub fn normalise_wire_state(mut value: Value) -> Value {
    if let Some(root) = value.as_object_mut() {
        for key in ["agents", "rooms", "messages", "dms", "deliveryQueues"] {
            if !root.contains_key(key) || root.get(key).is_some_and(Value::is_null) {
                root.insert(key.to_owned(), Value::Object(Map::new()));
            }
        }
        for key in ["agents", "rooms"] {
            if let Some(collection) = root.get_mut(key).and_then(Value::as_object_mut) {
                for entry in collection.values_mut() {
                    if let Some(obj) = entry.as_object_mut()
                        && (!obj.contains_key("version")
                            || obj.get("version").is_some_and(Value::is_null))
                    {
                        obj.insert("version".to_owned(), Value::from(1));
                    }
                }
            }
        }
    }
    value
}

/// Incremental newline-delimited JSON decoder for stream transports.
#[derive(Clone, Debug, Default)]
pub struct MessageBuffer {
    buffer: String,
}

impl MessageBuffer {
    /// Creates an empty line buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds incoming text chunks and returns all complete validated `MeshMessage` frames.
    pub fn feed(&mut self, chunk: &str) -> Vec<Result<MeshMessage, String>> {
        self.buffer.push_str(chunk);
        let mut results = Vec::new();
        while let Some(newline_pos) = self.buffer.find('\n') {
            let line = self.buffer[..newline_pos].trim().to_owned();
            self.buffer.drain(..=newline_pos);
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<ShapeValue>(&line) {
                Ok(val) => match parse_typed::<MeshMessage>("MeshMessageSchema", &val) {
                    Ok(msg) => results.push(Ok(msg)),
                    Err(issues) => {
                        let summary = issues
                            .into_iter()
                            .map(|issue| issue.message)
                            .collect::<Vec<_>>()
                            .join("; ");
                        results.push(Err(summary));
                    }
                },
                Err(err) => results.push(Err(err.to_string())),
            }
        }
        results
    }
}
