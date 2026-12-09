//! Sans-IO domain logic, formatting, authorisation, and pure helpers for `agent-comms`.

pub mod agent_table;
pub mod bind_retry;
pub mod bridge_pure;
pub mod claude_command;
pub mod dashboard_pure;
pub mod default_command;
pub mod delegation_policy;
pub mod display_name;
pub mod error_reporting;
pub mod gossip_extensions;
pub mod machine_list_groups;
pub mod mesh_store_shared;
pub mod ordering;
pub mod peer_link_error;
pub mod relay_selection;
pub mod request_timeouts;
pub mod room_discovery;
pub mod room_lookup;
pub mod room_path;
pub mod room_wire_extensions;
pub mod send_outcome;
pub mod version_report;
pub mod web_access;
pub mod wire_protocol;
