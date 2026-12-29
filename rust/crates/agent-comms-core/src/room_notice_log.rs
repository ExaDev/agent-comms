//! Durable room-notice log minting and `core/data` append helpers (`#506`).

use wire_mesh_kernel::domain::data_sync::append_own_entry;
use wire_mesh_kernel::domain::mint::MAX_EXACT_INTEGER;
use wire_mesh_kernel::domain::room::{NewRoomNotice, create_room_notice};
use wire_mesh_kernel::domain::room_path::device_id_to_hex;
use wire_mesh_kernel::ports::{Clock, Identity, KeyValueStorage};
use wire_mesh_kernel::wire::data::DataHaveFrame;
use wire_mesh_kernel::wire::identity::{DeviceId, IdentityKey};
use wire_mesh_kernel::wire::room::MessageRef;
use wire_mesh_kernel::wire::tokens::CoseSign1;

use crate::wire_mesh_bridge::{CaptureSigningIdentity, FixedClock, block_on_ready};

/// Caller options for minting and appending a room-send notice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomNoticeLogOptions {
    pub room: String,
    pub token: CoseSign1,
    pub content_type: String,
    pub content: Vec<u8>,
    pub refs: Option<Vec<MessageRef>>,
    pub valid_until: Option<u64>,
}

/// Prepared unsigned room-notice COSE_Sign1 paired with RFC 9052 `Sig_structure` bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedRoomNotice {
    pub unsigned_notice: CoseSign1,
    pub signing_input: Vec<u8>,
}

/// Storage write plan and resulting `data-have` frame for appending one log entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataSyncAppendPlan {
    pub seq: u64,
    pub head_key: String,
    pub entry_key: String,
    pub head_bytes: Vec<u8>,
    pub have_frame: DataHaveFrame,
}

/// Result of [`record_room_send_notice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRoomSendNotice {
    pub seq: u64,
    pub have_frame: DataHaveFrame,
}

fn is_plain_decimal(text: &str) -> bool {
    match text.as_bytes() {
        [] => false,
        [b'0'] => true,
        [first, rest @ ..] => (b'1'..=b'9').contains(first) && rest.iter().all(u8::is_ascii_digit),
    }
}

/// Storage key holding the decimal sequence head of `peer`'s `core/data` log.
#[must_use]
pub fn data_sync_head_key(peer: &DeviceId) -> String {
    format!("data/{}/head", device_id_to_hex(peer))
}

/// Storage key holding sequence `seq` of `peer`'s `core/data` log.
#[must_use]
pub fn data_sync_entry_key(peer: &DeviceId, seq: u64) -> String {
    format!("data/{}/entry/{seq}", device_id_to_hex(peer))
}

/// Parses `existing_head_raw` strictly and plans the next monotonic `core/data` log append.
///
/// # Errors
///
/// Returns an error if the stored head is malformed/corrupt or the next sequence exceeds
/// [`MAX_EXACT_INTEGER`].
pub fn plan_data_sync_append(
    peer: &DeviceId,
    existing_head_raw: Option<&[u8]>,
) -> Result<DataSyncAppendPlan, String> {
    let head = match existing_head_raw {
        None => 0_u64,
        Some(raw) => std::str::from_utf8(raw)
            .ok()
            .filter(|text| is_plain_decimal(text))
            .and_then(|text| text.parse::<u64>().ok())
            .filter(|value| *value <= MAX_EXACT_INTEGER)
            .ok_or_else(|| {
                format!(
                    "the head of the log of {} is not a decimal integer of at most 2^53 - 1",
                    device_id_to_hex(peer)
                )
            })?,
    };
    let seq = head.saturating_add(1);
    if seq > MAX_EXACT_INTEGER {
        return Err("the log is full: its next sequence is above 2^53 - 1".to_owned());
    }
    Ok(DataSyncAppendPlan {
        seq,
        head_key: data_sync_head_key(peer),
        entry_key: data_sync_entry_key(peer, seq),
        head_bytes: seq.to_string().into_bytes(),
        have_frame: DataHaveFrame {
            peer: *peer,
            head_seq: seq,
        },
    })
}

/// Synchronously assembles an unsigned `room-notice` COSE_Sign1 and captures its RFC 9052
/// `Sig_structure` signing input for external signing.
///
/// # Errors
///
/// Returns a message if clock/valid-until exceeds [`MAX_EXACT_INTEGER`] or sync capture fails.
pub fn prepare_room_notice_sign(
    poster_device_id: DeviceId,
    poster_key: IdentityKey,
    now_ms: u64,
    notice_id: Vec<u8>,
    options: RoomNoticeLogOptions,
) -> Result<PreparedRoomNotice, String> {
    let capture = CaptureSigningIdentity::new(poster_device_id, poster_key);
    let clock = FixedClock(now_ms);
    let unsigned_notice = block_on_ready(create_room_notice(
        &capture,
        &clock,
        NewRoomNotice {
            room: options.room,
            token: options.token,
            notice_id,
            content_type: options.content_type,
            content: options.content,
            refs: options.refs,
            valid_until: options.valid_until,
            key_epoch: None,
        },
    ))
    .map_err(str::to_owned)?
    .map_err(|err| format!("createRoomNotice failed: {err}"))?;
    let signing_input = capture
        .take_signing_input()
        .ok_or_else(|| "missing captured room-notice signing input".to_owned())?;
    Ok(PreparedRoomNotice {
        unsigned_notice,
        signing_input,
    })
}

/// Encodes a signed `room-notice` `COSE_Sign1` into canonical deterministic CBOR bytes.
#[must_use]
pub fn encode_room_notice_cbor(notice: &CoseSign1) -> Vec<u8> {
    notice.encode_to_vec()
}

/// Native async helper that mints a signed `room-notice`, encodes it as canonical CBOR, and appends
/// it to the poster's own `core/data` oplog.
///
/// # Errors
///
/// Returns a message if minting or oplog persistence fails.
pub async fn record_room_send_notice(
    identity: &dyn Identity,
    clock: &dyn Clock,
    storage: &dyn KeyValueStorage,
    notice_id: Vec<u8>,
    options: RoomNoticeLogOptions,
) -> Result<RecordedRoomSendNotice, String> {
    let notice = create_room_notice(
        identity,
        clock,
        NewRoomNotice {
            room: options.room,
            token: options.token,
            notice_id,
            content_type: options.content_type,
            content: options.content,
            refs: options.refs,
            valid_until: options.valid_until,
            key_epoch: None,
        },
    )
    .await
    .map_err(|err| format!("createRoomNotice failed: {err}"))?;
    let encoded = encode_room_notice_cbor(&notice);
    let (seq, have_frame) = append_own_entry(storage, identity.device_id(), encoded)
        .await
        .map_err(|err| format!("appendOwnEntry failed: {err}"))?;
    Ok(RecordedRoomSendNotice { seq, have_frame })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire_mesh_bridge::FixedClock;
    use wire_mesh_kernel::adapters::{MemoryStorage, NodeIdentity};
    use wire_mesh_kernel::domain::data_sync::handle_data_request;
    use wire_mesh_kernel::domain::mint::{MintCapabilityToken, mint_capability_token};
    use wire_mesh_kernel::domain::revocation::RevocationView;
    use wire_mesh_kernel::domain::room::{RoomNoticeVerdict, verify_room_notice};
    use wire_mesh_kernel::wire::data::DataRequestFrame;
    use wire_mesh_kernel::wire::tokens::{CapabilityScope, CapabilityVerb};

    const NOW_MS: u64 = 1_893_456_000_000;
    const HOUR_MS: u64 = 3_600_000;

    async fn mint_room_member_token(
        issuer: &NodeIdentity,
        bearer: &NodeIdentity,
        room_path: &str,
    ) -> CoseSign1 {
        mint_capability_token(MintCapabilityToken {
            identity: issuer,
            clock: &FixedClock(NOW_MS),
            token_id: vec![1; 16],
            bearer: *bearer.device_id(),
            capability: CapabilityVerb("room:member".to_owned()),
            scope: CapabilityScope {
                kind: "room".to_owned(),
                path: Some(room_path.to_owned()),
            },
            expires: NOW_MS + HOUR_MS,
            not_before: None,
            delegations_remaining: Some(0),
            parent: None,
            conditions: None,
            authorised_by: None,
            grants_capability: None,
            requests_capability: None,
        })
        .await
        .expect("mint")
    }

    #[test]
    fn records_verifiable_notice_and_increments_sequence() {
        block_on_ready(async {
            let owner = NodeIdentity::generate_es256();
            let poster = NodeIdentity::generate_es256();
            let room = crate::room_path::owner_named_room_path(
                &device_id_to_hex(owner.device_id()),
                "general",
            )
            .expect("room path");
            let token = mint_room_member_token(&owner, &poster, &room).await;
            let storage = MemoryStorage::new();
            let clock = FixedClock(NOW_MS);

            let first = record_room_send_notice(
                &poster,
                &clock,
                &storage,
                vec![2; 16],
                RoomNoticeLogOptions {
                    room: room.clone(),
                    token: token.clone(),
                    content_type: "text/plain".to_owned(),
                    content: b"hello room".to_vec(),
                    refs: None,
                    valid_until: None,
                },
            )
            .await
            .expect("first notice");
            assert_eq!(first.seq, 1);
            assert_eq!(first.have_frame.head_seq, 1);

            let second = record_room_send_notice(
                &poster,
                &clock,
                &storage,
                vec![3; 16],
                RoomNoticeLogOptions {
                    room: room.clone(),
                    token,
                    content_type: "text/plain".to_owned(),
                    content: b"second".to_vec(),
                    refs: None,
                    valid_until: None,
                },
            )
            .await
            .expect("second notice");
            assert_eq!(second.seq, 2);

            let entries = handle_data_request(
                &storage,
                &DataRequestFrame {
                    peer: *poster.device_id(),
                    from_seq: 0,
                },
                10,
            )
            .await
            .expect("read entries")
            .expect("some entries");
            assert_eq!(entries.entries.len(), 2);

            let decoded = CoseSign1::decode_bytes(&entries.entries[0]).expect("decode cose");
            let verdict = verify_room_notice(
                &poster,
                &clock,
                &RevocationView::new(),
                &decoded,
                Some(&room),
            )
            .await;
            match verdict {
                RoomNoticeVerdict::Valid { claims } => {
                    assert_eq!(claims.room, room);
                    assert_eq!(claims.content, b"hello room");
                }
                RoomNoticeVerdict::Invalid(reason) => {
                    panic!("expected valid notice, got {reason:?}");
                }
            }
        })
        .expect("future ready");
    }

    #[test]
    fn plan_data_sync_append_rejects_bad_heads_and_full_log() {
        let id = DeviceId([7; 32]);
        assert!(plan_data_sync_append(&id, Some(b"01")).is_err());
        assert!(plan_data_sync_append(&id, Some(b"+1")).is_err());
        assert!(
            plan_data_sync_append(&id, Some(MAX_EXACT_INTEGER.to_string().as_bytes())).is_err()
        );
        let ok = plan_data_sync_append(&id, Some(b"4")).expect("append from 4");
        assert_eq!(ok.seq, 5);
        assert_eq!(ok.head_bytes, b"5");

        let mut bad_opts = RoomNoticeLogOptions {
            room: "r".to_owned(),
            token: CoseSign1 {
                protected: vec![],
                unprotected: Default::default(),
                payload: None,
                signature: vec![],
            },
            content_type: "text/plain".to_owned(),
            content: vec![],
            refs: None,
            valid_until: Some(MAX_EXACT_INTEGER + 1),
        };
        let err = prepare_room_notice_sign(
            id,
            wire_mesh_kernel::wire::identity::IdentityKey {
                alg: -7,
                public_key: vec![0; 65],
            },
            NOW_MS,
            vec![1; 16],
            bad_opts.clone(),
        )
        .expect_err("valid_until > MAX_EXACT_INTEGER must fail");
        assert!(err.contains("createRoomNotice failed"));
        bad_opts.valid_until = None;
        let _ = bad_opts;
    }
}
