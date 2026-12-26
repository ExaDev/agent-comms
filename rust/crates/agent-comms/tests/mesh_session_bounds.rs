//! A node holds a bounded number of connections per live peer, however many peers come and go (`#624`, `#587`).

use std::collections::BTreeMap;
use std::time::Duration;

use agent_comms::mesh::{NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use agent_comms::std_host::StdHost;
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::identity::generate_identity;
use agent_comms_core::mesh_node::MeshNodeOptions;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_types::Visibility;
use tokio::net::{TcpListener, UdpSocket};

/// Consecutive unchanged samples that count as the mesh having settled.
const SETTLED_SAMPLES: usize = 40;
const SAMPLE_GAP: Duration = Duration::from_millis(25);
/// Upper bound on samples, so a tally that never stops changing fails the test instead of hanging it.
const MAX_SAMPLES: usize = 2000;
const PEERS: usize = 6;
const CHURN_ROUNDS: usize = 8;

async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    listener.local_addr().expect("addr").port()
}

async fn start_node(
    coordinator_port: u16,
    first_contact_port: Option<u16>,
) -> (NativeMeshNode, String) {
    let host = StdHost::new();
    let identity = generate_identity(&host).expect("identity");
    let peer_hex = hex_encode_lower(&identity.device_id);
    let mut config = NativeMeshConfig::new(identity);
    config.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        first_contact_port,
        ..MeshNodeOptions::default()
    };
    config.enable_gossip_interval = false;
    let node = NativeMeshNode::new(config, NativeMeshCallbacks::default()).expect("node");
    node.init().await.expect("init");
    // Registered before any peer is known to have connected, so peers only learn of it if the session shares it.
    node.register_agent(&RegisterAgentInput {
        name: peer_hex.chars().take(8).collect(),
        harness: "rust".to_owned(),
        cwd: "/tmp/session-bounds".to_owned(),
        pid: f64::from(std::process::id()),
        visibility: Visibility::Visible,
        tags: Vec::new(),
    })
    .await
    .expect("register");
    (node, peer_hex)
}

/// Waits until no node's session tally has changed for [`SETTLED_SAMPLES`] samples and returns the tallies.
async fn settled(nodes: &[(NativeMeshNode, String)]) -> Vec<BTreeMap<String, usize>> {
    let mut previous = Vec::new();
    let mut unchanged = 0;
    for _ in 0..MAX_SAMPLES {
        let current: Vec<_> = nodes.iter().map(|(n, _)| n.sessions_per_peer()).collect();
        if current == previous {
            unchanged += 1;
            if unchanged == SETTLED_SAMPLES {
                return current;
            }
        } else {
            unchanged = 0;
            previous = current;
        }
        tokio::time::sleep(SAMPLE_GAP).await;
    }
    panic!("session tallies never settled: {previous:?}");
}

/// Every node lists the agent of every other live node, so one session carried state both ways.
async fn assert_agents_converged(nodes: &[(NativeMeshNode, String)], when: &str) {
    let mut missing = Vec::new();
    for _ in 0..MAX_SAMPLES {
        missing = nodes
            .iter()
            .flat_map(|(node, id)| {
                let listed: Vec<String> = node.list_agents(id).into_iter().map(|a| a.id).collect();
                nodes
                    .iter()
                    .filter(move |(_, other)| other != id && !listed.contains(other))
                    .map(move |(_, other)| (id[..6].to_owned(), other[..6].to_owned()))
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        tokio::time::sleep(SAMPLE_GAP).await;
    }
    panic!("{when}: (node, agent it never learned of): {missing:?}");
}

/// Every node holds exactly one session to each other live node, and none to a departed one.
fn assert_one_session_per_live_peer(
    nodes: &[(NativeMeshNode, String)],
    tallies: &[BTreeMap<String, usize>],
    when: &str,
) {
    for ((_, id), tally) in nodes.iter().zip(tallies) {
        let expected: BTreeMap<String, usize> = nodes
            .iter()
            .filter(|(_, other)| other != id)
            .map(|(_, other)| (other.clone(), 1))
            .collect();
        let short = |t: &BTreeMap<String, usize>| {
            t.iter()
                .map(|(k, v)| (k.chars().take(6).collect::<String>(), *v))
                .collect::<Vec<_>>()
        };
        assert!(
            *tally == expected,
            "{when}: node {} holds {:?}, expected {:?}",
            &id[..6],
            short(tally),
            short(&expected),
        );
    }
}

async fn free_udp_port() -> u16 {
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind udp");
    socket.local_addr().expect("addr").port()
}

#[tokio::test]
async fn a_node_holds_one_session_per_live_peer_through_churn() {
    churn(None).await;
}

/// First contact is a second route by which each side learns of the other, so it can open its own dials.
#[tokio::test]
async fn first_contact_adds_no_second_session() {
    churn(Some(free_udp_port().await)).await;
}

async fn churn(first_contact: Option<u16>) {
    let port = free_port().await;
    let mut nodes = Vec::new();
    for _ in 0..PEERS {
        nodes.push(start_node(port, first_contact).await);
    }
    let tallies = settled(&nodes).await;
    for (tally, (_, id)) in tallies.iter().zip(&nodes) {
        eprintln!(
            "settled {}: {:?}",
            &id[..6],
            tally.values().collect::<Vec<_>>()
        );
    }

    for round in 0..CHURN_ROUNDS {
        // Replace the newest node, leaving the port holder in place.
        let (gone, _) = nodes.pop().expect("node");
        gone.shutdown().await;
        nodes.push(start_node(port, first_contact).await);
        let tallies = settled(&nodes).await;
        let totals: Vec<usize> = tallies.iter().map(|t| t.values().sum()).collect();
        eprintln!("round {round}: sessions per node {totals:?}");
    }

    let tallies = settled(&nodes).await;
    assert_one_session_per_live_peer(&nodes, &tallies, "after churn");
    assert_agents_converged(&nodes, "after churn").await;

    // The port holder leaves, then a newcomer arrives.
    let (holder, _) = nodes.remove(0);
    holder.shutdown().await;
    let tallies = settled(&nodes).await;
    assert_one_session_per_live_peer(&nodes, &tallies, "after the port holder left");
    assert_agents_converged(&nodes, "after the port holder left").await;
    nodes.push(start_node(port, first_contact).await);
    let tallies = settled(&nodes).await;
    assert_one_session_per_live_peer(&nodes, &tallies, "after a newcomer joined the new holder");
    assert_agents_converged(&nodes, "after a newcomer joined the new holder").await;

    for (node, _) in nodes {
        node.shutdown().await;
    }
}
