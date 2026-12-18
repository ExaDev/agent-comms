//! Bounded, expiring table of LAN web UIs heard via web beacons and `lan_web_uis` formatting (`#500`).

use std::cmp::Ordering;

use agent_comms_types::OrderedMap;
use serde::{Deserialize, Serialize};

use crate::name_claim::format_ecma_number;
use crate::naming::id_with_names;
use crate::naming_actions::NamingActionResult;
use crate::ordering::compare_code_units;

/// First-contact UDP beacon interval in milliseconds.
pub const FIRST_CONTACT_INTERVAL_MS: u64 = 30_000;

/// Number of missed beacon intervals before a LAN web UI entry expires.
pub const BEACON_STALE_MISSED_TICKS: u64 = 3;

/// Expiry duration for LAN web UI beacon entries (90s).
pub const LAN_WEB_UI_STALE_AFTER_MS: u64 = FIRST_CONTACT_INTERVAL_MS * BEACON_STALE_MISSED_TICKS;

/// One neighbouring web UI as last heard over UDP first contact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanWebUiEntry {
    pub peer_id: String,
    pub host: String,
    pub web_port: f64,
    pub heard_at_ms: f64,
}

/// Expiring table of neighbouring LAN web UIs keyed by peer ID.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LanWebUis {
    entries: OrderedMap<LanWebUiEntry>,
}

impl LanWebUis {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records or refreshes a peer's LAN web UI entry at `now_ms`.
    pub fn record(
        &mut self,
        peer_id: impl Into<String>,
        host: impl Into<String>,
        web_port: f64,
        now_ms: f64,
    ) -> LanWebUiEntry {
        let peer_id = peer_id.into();
        let entry = LanWebUiEntry {
            peer_id: peer_id.clone(),
            host: host.into(),
            web_port,
            heard_at_ms: now_ms,
        };
        self.entries.set(peer_id, entry.clone());
        entry
    }

    /// Evicts entries strictly older than `now_ms - LAN_WEB_UI_STALE_AFTER_MS` and returns the rest
    /// sorted by UTF-16 code units of `peer_id`.
    pub fn list(&mut self, now_ms: f64) -> Vec<LanWebUiEntry> {
        let cutoff = now_ms - (LAN_WEB_UI_STALE_AFTER_MS as f64);
        self.entries
            .0
            .retain(|(_, entry)| entry.heard_at_ms >= cutoff);
        let mut out: Vec<LanWebUiEntry> = self.entries.iter().map(|(_, e)| e.clone()).collect();
        out.sort_by(|a, b| match compare_code_units(&a.peer_id, &b.peer_id) {
            -1 => Ordering::Less,
            1 => Ordering::Greater,
            _ => Ordering::Equal,
        });
        out
    }
}

/// Formats the `lan_web_uis` tool response (`None` when the store is not mesh-backed).
#[must_use]
pub fn format_lan_web_uis_action(
    entries: Option<&[(LanWebUiEntry, String)]>,
) -> NamingActionResult {
    let Some(list) = entries else {
        return NamingActionResult {
            content:
                "lan_web_uis requires a mesh-backed store (this session is running on FileStore)"
                    .to_owned(),
            is_error: true,
        };
    };
    if list.is_empty() {
        return NamingActionResult {
            content: "No LAN web UIs heard. A bridge announces its web UI on the local network only while it is bound beyond loopback (AGENT_COMMS_WEB_HOST).".to_owned(),
            is_error: false,
        };
    }
    let lines: Vec<String> = list
        .iter()
        .map(|(entry, names)| {
            format!(
                "http://{}:{}  {}",
                entry.host,
                format_ecma_number(entry.web_port),
                id_with_names(&entry.peer_id, names),
            )
        })
        .collect();
    NamingActionResult {
        content: format!("LAN web UIs:\n{}", lines.join("\n")),
        is_error: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_replaces_and_expires_at_exact_cutoff() {
        let mut table = LanWebUis::new();
        table.record("peer-c", "192.168.1.6", 55213.0, 1000.0);
        table.record("peer-b", "192.168.1.5", 55214.0, 1000.0);
        assert_eq!(
            table
                .list(1000.0)
                .into_iter()
                .map(|e| e.peer_id)
                .collect::<Vec<_>>(),
            vec!["peer-b".to_owned(), "peer-c".to_owned()]
        );

        // Replacement updates port and refreshes timestamp.
        table.record("peer-b", "192.168.1.5", 55299.0, 11_000.0);
        let exact_cutoff_time = 1000.0 + (LAN_WEB_UI_STALE_AFTER_MS as f64);
        assert_eq!(table.list(exact_cutoff_time).len(), 2);

        // One tick later drops peer-c while keeping peer-b.
        let remaining = table.list(exact_cutoff_time + 1.0);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].peer_id, "peer-b");
        assert_eq!(remaining[0].web_port, 55299.0);
    }

    #[test]
    fn formats_lan_web_uis_responses() {
        assert!(format_lan_web_uis_action(None).is_error);
        assert!(
            format_lan_web_uis_action(Some(&[]))
                .content
                .contains("No LAN web UIs heard")
        );
        let peer_b = "b".repeat(64);
        let formatted = format_lan_web_uis_action(Some(&[(
            LanWebUiEntry {
                peer_id: peer_b.clone(),
                host: "192.168.1.5".to_owned(),
                web_port: 55213.0,
                heard_at_ms: 1000.0,
            },
            String::new(),
        )]));
        assert!(!formatted.is_error);
        assert_eq!(
            formatted.content,
            format!("LAN web UIs:\nhttp://192.168.1.5:55213  {peer_b}")
        );
    }
}
