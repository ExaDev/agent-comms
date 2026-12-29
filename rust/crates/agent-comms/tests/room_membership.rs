//! Who may speak in a room over a relay once somebody has been removed or has restarted, and what a sender is told whose account is trusted but not yet proven.

#[path = "common/ports.rs"]
mod ports;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_comms::mesh::{
    NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode, NativeRoomVerbHandler, RelayServer,
    RelayServerOptions, SessionRequestContext,
};
use agent_comms::std_host::StdHost;
use agent_comms_core::agent_registry::RegisterAgentInput;
use agent_comms_core::identity::{PeerIdentity, generate_identity};
use agent_comms_core::identity_store::{
    IdentitySlot, SlotStore, TokenHolder, load_or_create_identity, room_token_holder,
};
use agent_comms_core::mesh_node::MeshNodeOptions;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::room_path::dm_room_path;
use agent_comms_core::room_wire_extensions::INVITEE_IS_MEMBER_EXT_KEY;
use agent_comms_core::wire_mesh_bridge::cose_sign1_from_token_data;
use agent_comms_types::{DeliveryEvent, MessageDelivery, RoomType, Visibility};
use ports::port_no_system_hands_out;
use wire_mesh_kernel::domain::IncomingManageRequest;
use wire_mesh_kernel::domain::room_path::device_id_from_hex;
use wire_mesh_kernel::ports::Identity;
use wire_mesh_kernel::wire::management::{ManageCommand, ManageOk, ManageOutcome, ManageParams};
use wire_mesh_kernel::wire::room_params::{RoomInvite, RoomSend};
use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb, CoseSign1};
use wire_mesh_kernel::wire::value::{CanonicalMap, CborValue};

const LOOPBACK: &str = "127.0.0.1";
const TEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Trusted to keep a node on the relay when it trusts nobody there.
const NOBODY: &str = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";

type Deliveries = Arc<Mutex<Vec<DeliveryEvent>>>;

async fn wait_until(mut holds: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + TEST_TIMEOUT;
    while !holds() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn open_relay() -> (Arc<RelayServer>, String) {
    let identity = generate_identity(&StdHost::new()).expect("relay identity");
    let wire: Arc<dyn Identity> = Arc::new(identity.to_wire_mesh_identity().expect("relay key"));
    let relay = RelayServer::start(RelayServerOptions::new(
        LOOPBACK,
        wire,
        Arc::new(|_| true),
        Arc::new(|_| {}),
    ))
    .await
    .expect("start relay");
    let url = relay.addresses()[0].clone();
    (relay, url)
}

fn new_identity() -> (PeerIdentity, String) {
    let identity = generate_identity(&StdHost::new()).expect("identity");
    let id = hex_encode_lower(&identity.device_id);
    (identity, id)
}

fn config(identity: &PeerIdentity, relay: &str, coordinator_port: u16) -> NativeMeshConfig {
    let mut config = NativeMeshConfig::new(identity.clone());
    config.node_options = MeshNodeOptions {
        coordinator_port,
        coordinator_claim_wait_ms: 150,
        hub_url: Some(relay.to_owned()),
        ..MeshNodeOptions::default()
    };
    config.relay_listen_host = LOOPBACK.to_owned();
    config.presence_readvertise_interval_ms = 300;
    config.hub_link_poll_interval_ms = 60;
    config
}

async fn start(
    config: NativeMeshConfig,
    mut callbacks: NativeMeshCallbacks,
    name: &str,
) -> (NativeMeshNode, Deliveries) {
    let deliveries: Deliveries = Arc::default();
    let log = Arc::clone(&deliveries);
    callbacks.on_delivery = Some(Arc::new(move |_, event| {
        log.lock().expect("deliveries").push(event.clone());
    }));
    let node = NativeMeshNode::new(config, callbacks).expect("node");
    node.init().await.expect("init");
    node.register_agent(&RegisterAgentInput {
        name: name.to_owned(),
        harness: "test".to_owned(),
        cwd: format!("/tmp/{name}"),
        pid: f64::from(std::process::id()),
        visibility: Visibility::Visible,
        tags: Vec::new(),
    })
    .await
    .expect("register");
    (node, deliveries)
}

fn sees(node: &NativeMeshNode, other: &str) -> bool {
    node.list_agents(node.peer_id())
        .iter()
        .any(|agent| agent.id == other)
}

/// Waits until `from` has a channel to `to`, which its first request sets up.
async fn reach(from: &NativeMeshNode, to: &str) {
    let deadline = Instant::now() + TEST_TIMEOUT;
    while !matches!(from.query_version(to).await, ManageOutcome::Ok(_)) {
        assert!(Instant::now() < deadline, "no channel to {to}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn join(owner: &NativeMeshNode, joiner: &NativeMeshNode, room: &str) {
    reach(joiner, owner.peer_id()).await;
    let accept = async {
        wait_until(
            || !owner.list_pending_room_joins().is_empty(),
            "the owner sees the join request",
        )
        .await;
        owner
            .accept_room_join(room, joiner.peer_id())
            .expect("accept");
    };
    let (joined, ()) = tokio::join!(joiner.join_room(room, joiner.peer_id()), accept);
    joined.expect("join");
}

async fn speak(
    from: &NativeMeshNode,
    to: &str,
    room: &str,
    token: Option<CoseSign1>,
    id: u8,
) -> ManageOutcome {
    let command = ManageCommand {
        verb: CapabilityVerb("room:member".to_owned()),
        params: ManageParams::RoomSend(RoomSend {
            message_id: vec![id; 16],
            sent_at: 1_900_000_000_000,
            text: "hello".to_owned(),
            content_type: None,
            refs: None,
            extra: CanonicalMap::new(),
        }),
    };
    let scope = CapabilityScope {
        kind: "room".to_owned(),
        path: Some(room.to_owned()),
    };
    from.send_room_request(to, command, scope, token).await
}

/// Sends `to` an invitation with a token `owner` made for it, which says that the owner has it as a member.
async fn invite_as_member(
    from: &NativeMeshNode,
    owner: &NativeMeshNode,
    to: &str,
    room: &str,
) -> ManageOutcome {
    let token = owner.mint_room_member_token(room, to).await.expect("token");
    let mut extra = CanonicalMap::new();
    let _ = extra.insert(INVITEE_IS_MEMBER_EXT_KEY.to_owned(), CborValue::Bool(true));
    let command = ManageCommand {
        verb: CapabilityVerb("room:member".to_owned()),
        params: ManageParams::RoomInvite(RoomInvite {
            invitee: device_id_from_hex(to).expect("device"),
            token: cose_sign1_from_token_data(&token),
            extra,
        }),
    };
    let scope = CapabilityScope {
        kind: "room".to_owned(),
        path: Some(room.to_owned()),
    };
    from.send_room_request(to, command, scope, None).await
}

fn refusal(outcome: &ManageOutcome) -> Option<&str> {
    match outcome {
        ManageOutcome::Error(error) => Some(&error.code),
        ManageOutcome::Ok(_) => None,
    }
}

/// Takes the token out of an invitation and does nothing else with it.
struct KeepToken(Arc<Mutex<Option<CoseSign1>>>);

#[async_trait::async_trait]
impl NativeRoomVerbHandler for KeepToken {
    async fn handle(
        &self,
        request: IncomingManageRequest,
        _: SessionRequestContext,
    ) -> ManageOutcome {
        if let ManageParams::RoomInvite(invite) = request.command.params {
            *self.0.lock().expect("token") = Some(invite.token);
        }
        ManageOutcome::Ok(ManageOk::default())
    }
}

/// A data directory that is removed with its test.
struct DataDir(PathBuf);

impl DataDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("ac-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).expect("data directory");
        Self(path)
    }

    fn slot(&self) -> IdentitySlot {
        let mut slot = IdentitySlot::new("test", "/tmp/owner");
        slot.data_dir = Some(self.0.display().to_string());
        slot
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An owner with a private room and a device it invited, which kept the token and has not joined.
struct Invitation {
    relay: Arc<RelayServer>,
    owner_config: NativeMeshConfig,
    owner: NativeMeshNode,
    owner_id: String,
    member: NativeMeshNode,
    member_id: String,
    room: String,
    token: Option<CoseSign1>,
}

async fn invitation(data: &DataDir) -> Invitation {
    let (relay, url) = open_relay().await;
    let identity = load_or_create_identity(&mut SlotStore::new(), &StdHost::new(), &data.slot())
        .expect("owner identity");
    let mut owner_config = config(&identity, &url, port_no_system_hands_out());
    owner_config.node_options.slot = Some(data.slot());
    let (owner, _) = start(
        owner_config.clone(),
        NativeMeshCallbacks::default(),
        "owner",
    )
    .await;
    let owner_id = owner.peer_id().to_owned();

    let (member_identity, member_id) = new_identity();
    let kept = Arc::default();
    let mut callbacks = NativeMeshCallbacks::default();
    callbacks.room_verb_handlers.insert(
        "room.invite".to_owned(),
        Arc::new(KeepToken(Arc::clone(&kept))),
    );
    let member_config = config(&member_identity, &url, port_no_system_hands_out());
    let (member, _) = start(member_config, callbacks, "member").await;
    owner.add_trusted_gateway(&member_id).await.expect("trust");
    member.add_trusted_gateway(&owner_id).await.expect("trust");
    wait_until(
        || sees(&owner, &member_id) && sees(&member, &owner_id),
        "owner and member see each other",
    )
    .await;

    let room = owner
        .create_room("general", RoomType::Private, &owner_id, "")
        .await
        .expect("room")
        .id;
    owner
        .invite_to_room(&room, &member_id, &owner_id)
        .await
        .expect("invite");
    let token = kept.lock().expect("token").clone();
    assert!(token.is_some(), "the invitation brought a token");
    reach(&member, &owner_id).await;
    Invitation {
        relay,
        owner_config,
        owner,
        owner_id,
        member,
        member_id,
        room,
        token,
    }
}

/// A member is invited, may join, and is removed by an owner that no longer trusts it. The token of the invitation is then used, also after the owner restarted.
async fn speaks_after_removal(joins: bool, data: &DataDir) -> [Option<String>; 2] {
    let Invitation {
        relay,
        owner_config,
        owner,
        owner_id,
        member,
        member_id,
        room,
        token,
    } = invitation(data).await;
    if joins {
        join(&owner, &member, &room).await;
    }
    let before = speak(&member, &owner_id, &room, token.clone(), 1).await;
    assert_eq!(refusal(&before), None, "a member may speak");

    owner
        .kick_from_room(&room, &member_id, &owner_id)
        .await
        .expect("kick");
    owner.add_trusted_gateway(NOBODY).await.expect("trust");
    owner
        .remove_trusted_gateway(&member_id)
        .await
        .expect("distrust");
    let removed = speak(&member, &owner_id, &room, token.clone(), 2).await;

    owner.shutdown().await;
    let (owner, _) = start(owner_config, NativeMeshCallbacks::default(), "owner").await;
    wait_until(|| owner.hub_is_connected(), "the owner is back").await;
    reach(&member, &owner_id).await;
    let restarted = speak(&member, &owner_id, &room, token, 3).await;

    owner.shutdown().await;
    member.shutdown().await;
    relay.stop().await;
    [removed, restarted].map(|outcome| refusal(&outcome).map(str::to_owned))
}

#[tokio::test]
async fn every_token_of_a_removed_member_ends_also_after_a_restart() {
    for joins in [false, true] {
        let data = DataDir::new(if joins { "joined" } else { "invited" });
        let refused = Some("unauthorized".to_owned());
        assert_eq!(
            speaks_after_removal(joins, &data).await,
            [refused.clone(), refused],
            "joined: {joins}"
        );
    }
}

#[tokio::test]
async fn an_invitation_ends_with_its_room() {
    let data = DataDir::new("destroyed");
    let invited = invitation(&data).await;
    let speak = |id| {
        speak(
            &invited.member,
            &invited.owner_id,
            &invited.room,
            invited.token.clone(),
            id,
        )
    };
    assert_eq!(refusal(&speak(1).await), None, "the token is good");
    invited
        .owner
        .destroy_room(&invited.room, &invited.owner_id)
        .await
        .expect("destroy");
    assert_eq!(refusal(&speak(2).await), Some("unauthorized"));
    invited.owner.shutdown().await;
    invited.member.shutdown().await;
    invited.relay.stop().await;
}

/// An invitation brings a token, and what is kept over a restart has to tell it from a member's.
#[tokio::test]
async fn an_unanswered_invitation_is_still_one_after_a_restart() {
    let (relay, url) = open_relay().await;
    let (owner_identity, owner_id) = new_identity();
    let owner_config = config(&owner_identity, &url, port_no_system_hands_out());
    let (owner, _) = start(owner_config, NativeMeshCallbacks::default(), "owner").await;
    let data = DataDir::new("unanswered");
    let identity = load_or_create_identity(&mut SlotStore::new(), &StdHost::new(), &data.slot())
        .expect("invited identity");
    let id = hex_encode_lower(&identity.device_id);
    let mut invited_config = config(&identity, &url, port_no_system_hands_out());
    invited_config.node_options.slot = Some(data.slot());
    owner.add_trusted_gateway(&id).await.expect("trust");
    let room = owner
        .create_room("general", RoomType::Private, &owner_id, "")
        .await
        .expect("room")
        .id;
    let token = owner
        .mint_room_member_token(&room, &owner_id)
        .await
        .expect("token");
    let token = Some(cose_sign1_from_token_data(&token));

    let wake = async || {
        let quiet = NativeMeshCallbacks::default();
        let (invited, _) = start(invited_config.clone(), quiet, "invited").await;
        invited.add_trusted_gateway(&owner_id).await.expect("trust");
        wait_until(
            || sees(&owner, &id) && sees(&invited, &owner_id),
            "owner and invited see each other",
        )
        .await;
        reach(&owner, &id).await;
        invited
    };
    let hears = async |message| {
        let outcome = speak(&owner, &id, &room, token.clone(), message).await;
        refusal(&outcome).map(str::to_owned)
    };
    let refused = Some("unauthorized".to_owned());
    let listed_as_member = |node: &NativeMeshNode| {
        node.list_rooms(&id)
            .iter()
            .any(|listed| listed.id == room && listed.members.contains(&id))
    };

    let invited = wake().await;
    let outcome = invite_as_member(&owner, &owner, &id, &room).await;
    assert_eq!(refusal(&outcome), None, "an invitation from the owner");
    assert_eq!(hears(9).await, refused, "a member only by the owner's word");
    let invite = || owner.invite_to_room(&room, &id, &owner_id);
    invite().await.expect("invite");
    assert_eq!(hears(1).await, refused, "invited");
    invited.shutdown().await;

    let invited = wake().await;
    assert_eq!(hears(2).await, refused, "invited, then restarted");
    join(&owner, &invited, &room).await;
    assert_eq!(hears(3).await, None, "joined");
    invited.shutdown().await;

    let invited = wake().await;
    assert_eq!(hears(4).await, None, "joined, then restarted");
    invite().await.expect("invite");
    assert_eq!(hears(5).await, None, "a member invited again");
    owner
        .kick_from_room(&room, &id, &owner_id)
        .await
        .expect("kick");
    invite().await.expect("invite");
    assert_eq!(hears(6).await, refused, "removed, then invited again");
    assert!(!listed_as_member(&invited), "removed, then invited again");
    join(&owner, &invited, &room).await;
    assert_eq!(hears(7).await, None, "joined again");
    assert!(listed_as_member(&invited), "joined again");
    owner
        .kick_from_room(&room, &id, &owner_id)
        .await
        .expect("kick");
    invited.shutdown().await;

    let invited = wake().await;
    invite().await.expect("invite");
    assert_eq!(hears(8).await, refused, "removed, restarted, invited again");

    invited.shutdown().await;
    owner.shutdown().await;
    relay.stop().await;
}

/// An owner that restarts keeps the grants it gave and not its rooms, so a room it makes again under the same name has the old grants and none of the members.
#[tokio::test]
async fn an_invitation_to_a_room_made_again_does_not_make_a_member() {
    let data = DataDir::new("again-owner");
    let Invitation {
        relay,
        owner_config,
        owner,
        owner_id,
        member: other,
        member_id: other_id,
        room,
        token: _,
    } = invitation(&data).await;
    let relay_url = relay.addresses()[0].clone();
    let member_data = DataDir::new("again-member");
    let identity =
        load_or_create_identity(&mut SlotStore::new(), &StdHost::new(), &member_data.slot())
            .expect("member identity");
    let id = hex_encode_lower(&identity.device_id);
    let mut member_config = config(&identity, &relay_url, port_no_system_hands_out());
    member_config.node_options.slot = Some(member_data.slot());
    let (member, _) = start(member_config, NativeMeshCallbacks::default(), "again").await;
    owner.add_trusted_gateway(&id).await.expect("trust");
    member.add_trusted_gateway(&owner_id).await.expect("trust");
    member.add_trusted_gateway(&other_id).await.expect("trust");
    other.add_trusted_gateway(&id).await.expect("trust");
    wait_until(
        || {
            sees(&owner, &id)
                && sees(&member, &owner_id)
                && sees(&other, &id)
                && sees(&member, &other_id)
        },
        "all see each other",
    )
    .await;
    let is_member = || {
        Some(TokenHolder::Member)
            == room_token_holder(
                &SlotStore::new(),
                &StdHost::new(),
                &member_data.slot(),
                &room,
            )
            .expect("slot")
    };
    reach(&owner, &id).await;
    owner
        .invite_to_room(&room, &id, &owner_id)
        .await
        .expect("invite");
    join(&owner, &member, &room).await;
    assert!(is_member(), "joined");

    reach(&other, &id).await;
    let outcome = invite_as_member(&other, &owner, &id, &room).await;
    assert_eq!(refusal(&outcome), Some("unauthorized"));
    assert!(is_member(), "only the owner invites");

    owner.shutdown().await;
    let (owner, _) = start(owner_config, NativeMeshCallbacks::default(), "owner").await;
    owner.add_trusted_gateway(&id).await.expect("trust");
    wait_until(|| sees(&owner, &id), "the owner is back").await;
    owner
        .create_room("general", RoomType::Private, &owner_id, "")
        .await
        .expect("room");
    reach(&owner, &id).await;
    owner
        .invite_to_room(&room, &id, &owner_id)
        .await
        .expect("invite");
    assert!(!is_member(), "the room was made again");

    member.shutdown().await;
    other.shutdown().await;
    owner.shutdown().await;
    relay.stop().await;
}

/// A device that has the owner's record of a public room joins it on that record, without asking the owner.
#[tokio::test]
async fn joining_on_a_record_answers_the_invitation() {
    let (relay, url) = open_relay().await;
    let machine = port_no_system_hands_out();
    let (owner_identity, owner_id) = new_identity();
    let owner_config = config(&owner_identity, &url, machine);
    let (owner, _) = start(owner_config, NativeMeshCallbacks::default(), "owner").await;
    let room = owner
        .create_room("general", RoomType::Public, &owner_id, "")
        .await
        .expect("room")
        .id;
    let data = DataDir::new("on-record");
    let identity = load_or_create_identity(&mut SlotStore::new(), &StdHost::new(), &data.slot())
        .expect("invited identity");
    let id = hex_encode_lower(&identity.device_id);
    let mut invited_config = config(&identity, &url, machine);
    invited_config.node_options.slot = Some(data.slot());
    let quiet = NativeMeshCallbacks::default();
    let (invited, _) = start(invited_config, quiet, "invited").await;
    wait_until(
        || sees(&owner, &id) && invited.get_room(&room).is_some(),
        "the owner's record arrives",
    )
    .await;

    // What a restarted process would read.
    let is_member = || {
        let holder = room_token_holder(&SlotStore::new(), &StdHost::new(), &data.slot(), &room);
        holder.expect("slot") == Some(TokenHolder::Member)
    };
    owner
        .invite_to_room(&room, &id, &owner_id)
        .await
        .expect("invite");
    assert!(!is_member(), "invited");
    invited.join_room(&room, &id).await.expect("join");
    assert!(is_member(), "joined");

    invited.shutdown().await;
    owner.shutdown().await;
    relay.stop().await;
}

/// After a restart a member holds its token and no record of the room, or the older record of another agent of its machine, which does not name it.
#[tokio::test]
async fn a_member_that_restarted_still_hears_its_room() {
    for beside_a_sibling in [false, true] {
        let (relay, url) = open_relay().await;
        let (owner_identity, owner_id) = new_identity();
        let (sibling_identity, sibling_id) = new_identity();
        let (member_identity, member_id) = new_identity();
        let machine = port_no_system_hands_out();
        let quiet = NativeMeshCallbacks::default;

        let owner_config = config(&owner_identity, &url, port_no_system_hands_out());
        let (owner, _) = start(owner_config, quiet(), "owner").await;
        owner.add_trusted_gateway(&member_id).await.expect("trust");
        owner.add_trusted_gateway(&sibling_id).await.expect("trust");
        let room = owner
            .create_room("general", RoomType::Public, &owner_id, "")
            .await
            .expect("room")
            .id;
        let mut siblings = Vec::new();
        if beside_a_sibling {
            let sibling_config = config(&sibling_identity, &url, machine);
            let (sibling, _) = start(sibling_config, quiet(), "sibling").await;
            // So that the member keeps to the relay of this test and not its sibling's.
            sibling.set_relay_eligible(false);
            sibling.add_trusted_gateway(&owner_id).await.expect("trust");
            wait_until(|| sees(&sibling, &owner_id), "the sibling sees the owner").await;
            join(&owner, &sibling, &room).await;
            siblings.push(sibling);
        }

        owner
            .join_room_local(&room, &member_id, false)
            .await
            .expect("the owner has the member on record");
        let token = owner
            .mint_room_member_token(&room, &member_id)
            .await
            .expect("token");
        let member_config = config(&member_identity, &url, machine);
        let (member, heard) = start(member_config, quiet(), "member").await;
        member.store_room_token(&room, &token).expect("store");
        member.add_trusted_gateway(&owner_id).await.expect("trust");
        wait_until(
            || sees(&owner, &member_id) && sees(&member, &owner_id),
            "owner and member see each other",
        )
        .await;
        if beside_a_sibling {
            wait_until(
                || member.get_room(&room).is_some(),
                "the sibling's record arrives",
            )
            .await;
        }
        reach(&owner, &member_id).await;

        let sent = owner
            .send_room_message_with_deliveries(&room, &owner_id, "hello", None, None)
            .await
            .expect("send");
        let delivery = sent
            .deliveries
            .iter()
            .find(|delivery| delivery.member == member_id)
            .map(|delivery| &delivery.delivery);
        assert_eq!(
            delivery,
            Some(&MessageDelivery::Delivered),
            "sibling: {beside_a_sibling}"
        );
        assert!(
            heard
                .lock()
                .expect("deliveries")
                .iter()
                .any(|event| matches!(event, DeliveryEvent::RoomMessage { .. })),
            "sibling: {beside_a_sibling}"
        );

        member.shutdown().await;
        for sibling in siblings {
            sibling.shutdown().await;
        }
        owner.shutdown().await;
        relay.stop().await;
    }
}

/// The proof that an account vouches for a device may come after the device's first request, so the sender is told to try again. A receiver that trusts no account or machine refuses for good.
#[tokio::test]
async fn a_sender_that_may_yet_be_vouched_for_is_told_to_try_again() {
    let (relay, url) = open_relay().await;
    let (sender_identity, sender_id) = new_identity();
    let sender_config = config(&sender_identity, &url, port_no_system_hands_out());
    let (sender, _) = start(sender_config, NativeMeshCallbacks::default(), "sender").await;
    for (trusts_an_account, expected) in [(true, "not_connected"), (false, "unauthorized")] {
        let (identity, id) = new_identity();
        let receiver_config = config(&identity, &url, port_no_system_hands_out());
        let (receiver, heard) =
            start(receiver_config, NativeMeshCallbacks::default(), "receiver").await;
        if trusts_an_account {
            let (_, account) = new_identity();
            receiver
                .add_trusted_gateway_principal(&account)
                .await
                .expect("trust an account");
        } else {
            receiver.add_trusted_gateway(NOBODY).await.expect("trust");
        }
        sender.add_trusted_gateway(&id).await.expect("trust");
        reach(&sender, &id).await;
        let dm = dm_room_path(&sender_id, &id).expect("dm path");
        let outcome = speak(&sender, &id, &dm, None, 1).await;
        assert_eq!(refusal(&outcome), Some(expected));
        assert!(heard.lock().expect("deliveries").is_empty());
        receiver.shutdown().await;
    }
    sender.shutdown().await;
    relay.stop().await;
}
