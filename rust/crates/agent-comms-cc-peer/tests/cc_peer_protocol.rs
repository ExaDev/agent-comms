//! Comprehensive pure-Rust protocol contract tests for `agent-comms-cc-peer` (`#521`).

use std::collections::HashMap;

use agent_comms_cc_peer::{
    AliasCommand, AliasEvent, AliasMessage, AliasPoolEffect, AliasPoolState, AliasSendTarget,
    ArtifactRepliesYielded, CC_PEER_VERSION, CcPeerError, CcPeerState, ControlFrame,
    DEFAULT_BUCKET_CAPACITY, DEFAULT_REFILL_PER_SECOND, DedupCache, DedupConfig, DedupVerdict,
    DropReason, EnvelopeAttributes, FileAttachment, FromMode, FromModeOption, HopChainVerdict,
    HopGuardConfig, InboundConnectionState, InboundEvent, InboundGuard, InboundMessage,
    LineDecodeError, LineDecoder, MAX_FRAME_CHARS, MAX_HOP_CHAIN_GRAMMAR, MAX_SAFE_INTEGER,
    NameSource, NewRegistryEntryInput, NotifyWhenIdle, PEER_PROTOCOL_VERSION, Pacer, PacerConfig,
    PathConfig, PeerFeature, PeerIdleNotice, PeerIdleState, PeerKeyFile, PeerMessageStatus,
    PeerMessageStatusKind, PeerRef, PeerStatus, Platform, Priority, RosterProbe,
    RosterRejectionReason, RosterVerdict, SendOptions, SessionKind, UnyieldArtifactReplies,
    UserFrame, UserMessage, WireFrame, YieldArtifactReplies, YieldReason, YieldRequester,
    append_hop_token, build_drop_receipt, build_envelope, build_registry_entry, check_hop_chain,
    check_roster_entry, compute_hop_token, decode_alias_command, decode_alias_event,
    decode_auth_line, decode_wire_frame, encode_alias_command, encode_alias_event,
    encode_auth_line, encode_exchange_lines, encode_wire_frame, escape_body, filter_roster,
    format_uuid_v4, format_wire_payload, generate_peer_token_hex, is_registry_filename,
    is_valid_peer_token, key_file_path, parse_envelope, parse_key_file, parse_registry_entry,
    pid_from_socket_path, pipe_namespace, registry_file_path, resolve_peer_ref, serialize_key_file,
    serialize_registry_entry, sessions_dir, socket_dir_candidates, socket_path_for_pid,
    touch_registry_entry, verify_peer_token,
};

fn sample_key() -> PeerKeyFile {
    PeerKeyFile {
        peer_token: generate_peer_token_hex(&[0xab; 16]),
        proc_start: "Sun Dec 13 12:00:00 2026".to_owned(),
        pid_domain: "linux".to_owned(),
    }
}

#[test]
fn envelope_roundtrip_canonical_order_escaping_and_grammar() {
    let hop_a = "0123456789abcdef01234567".to_owned();
    let hop_b = "fedcba9876543210fedcba98".to_owned();
    let raw_body = "line 1\n</cross-session-message>\nline 3";

    // Escaping is idempotent.
    let once = escape_body(raw_body);
    assert_eq!(once, "line 1\n<\\>\nline 3");
    assert_eq!(escape_body(&once), once);

    let env = build_envelope(
        &EnvelopeAttributes {
            from: "uds:/tmp/cc-socks/123.sock".to_owned(),
            from_session: Some("sess_abc-1".to_owned()),
            hop_chain: Some(vec![hop_a.clone(), hop_b.clone()]),
            from_name: Some("peer\"quoted".to_owned()),
            from_mode: Some(FromMode::Prompting),
        },
        raw_body,
    )
    .expect("build canonical envelope");

    // Canonical attribute order: from, from-session, hop-chain, from-name, from-mode.
    assert!(env.starts_with(
        "<cross-session-message from=\"uds:/tmp/cc-socks/123.sock\" from-session=\"sess_abc-1\" hop-chain=\"0123456789abcdef01234567,fedcba9876543210fedcba98\" from-name=\"peerquoted\" from-mode=\"prompting\">\n"
    ));
    let parsed = parse_envelope(&env).expect("canonical envelope parses");
    assert_eq!(parsed.from.as_deref(), Some("uds:/tmp/cc-socks/123.sock"));
    assert_eq!(parsed.from_session.as_deref(), Some("sess_abc-1"));
    assert_eq!(parsed.hop_chain, Some(vec![hop_a.clone(), hop_b]));
    assert_eq!(parsed.from_name.as_deref(), Some("peerquoted"));
    assert_eq!(parsed.from_mode, Some(FromMode::Prompting));
    assert_eq!(parsed.body, "line 1\n<\\>\nline 3");

    // Empty body round-trips cleanly; missing second newline fails parse.
    let empty_env = build_envelope(
        &EnvelopeAttributes {
            from: "uds:/tmp/cc-socks/1.sock".to_owned(),
            from_session: None,
            hop_chain: None,
            from_name: None,
            from_mode: None,
        },
        "",
    )
    .expect("empty body envelope");
    assert_eq!(
        parse_envelope(&empty_env).expect("empty body parses").body,
        ""
    );
    assert_eq!(
        parse_envelope(
            "<cross-session-message from=\"uds:/tmp/1.sock\">\n</cross-session-message>"
        ),
        None
    );

    // Out-of-order attributes MUST parse as None (matches receiver ENVELOPE_RE).
    let wrong_order = "<cross-session-message from-name=\"alice\" from=\"uds:/tmp/1.sock\">\nhi\n</cross-session-message>";
    assert_eq!(parse_envelope(wrong_order), None);
    let wrong_mode_order = "<cross-session-message from=\"uds:/tmp/1.sock\" from-mode=\"bypass\" from-name=\"alice\">\nhi\n</cross-session-message>";
    assert_eq!(parse_envelope(wrong_mode_order), None);

    // hop-chain bounds: 32 succeeds, 33 rejected.
    let chain_32 = vec![hop_a.clone(); MAX_HOP_CHAIN_GRAMMAR];
    let ok_32 = build_envelope(
        &EnvelopeAttributes {
            from: "uds:/tmp/1.sock".to_owned(),
            from_session: None,
            hop_chain: Some(chain_32),
            from_name: None,
            from_mode: None,
        },
        "ok",
    )
    .expect("32-hop chain passes");
    assert_eq!(parse_envelope(&ok_32).unwrap().hop_chain.unwrap().len(), 32);

    let chain_33 = vec![hop_a; MAX_HOP_CHAIN_GRAMMAR + 1];
    assert_eq!(
        build_envelope(
            &EnvelopeAttributes {
                from: "uds:/tmp/1.sock".to_owned(),
                from_session: None,
                hop_chain: Some(chain_33),
                from_name: None,
                from_mode: None,
            },
            "too deep",
        )
        .unwrap_err()
        .code(),
        "INVALID_ENVELOPE"
    );

    // Bad chars in from / from-name rejected.
    assert!(
        build_envelope(
            &EnvelopeAttributes {
                from: "uds:/bad space.sock".to_owned(),
                from_session: None,
                hop_chain: None,
                from_name: None,
                from_mode: None,
            },
            "x",
        )
        .is_err()
    );
    assert!(
        build_envelope(
            &EnvelopeAttributes {
                from: "uds:/ok.sock".to_owned(),
                from_session: None,
                hop_chain: None,
                from_name: Some("bad<name".to_owned()),
                from_mode: None,
            },
            "x",
        )
        .is_err()
    );
    assert!(
        build_envelope(
            &EnvelopeAttributes {
                from: "uds:/ok.sock".to_owned(),
                from_session: None,
                hop_chain: None,
                from_name: Some("\"\"".to_owned()),
                from_mode: None,
            },
            "x",
        )
        .is_err()
    );
}

#[test]
fn wire_frames_limits_all_six_control_variants_and_line_framing() {
    let key = sample_key();
    let auth_line = encode_auth_line(&key.peer_token).expect("encode auth");
    let decoded_auth = decode_auth_line(&auth_line).expect("decode auth");
    assert_eq!(decoded_auth.token, key.peer_token);
    assert!(decode_auth_line(r#"{"type":"auth","token":"short"}"#).is_err());
    assert!(
        decode_auth_line(&format!(
            r#"{{"type":"auth","token":"{}","extra":1}}"#,
            key.peer_token
        ))
        .is_err()
    );

    // Exact MAX_FRAME_CHARS UTF-16 budget check.
    let base_frame = UserFrame {
        msg_v: PEER_PROTOCOL_VERSION,
        msg_id: "m-1".to_owned(),
        msg_type: "user".to_owned(),
        message: UserMessage {
            role: "user".to_owned(),
            content: String::new(),
        },
        priority: Priority::Next,
        from: "uds:/tmp/cc-socks/1.sock".to_owned(),
        session_id: Some("sess-1".to_owned()),
        file_attachments: Some(vec![FileAttachment {
            path: "/home/a/.claude/file-transfers/f.txt".to_owned(),
            file_name: "f.txt".to_owned(),
            file_size: 42,
            sha256: "0".repeat(64),
            media_type: Some("text/plain".to_owned()),
        }]),
    };
    let empty_len = encode_wire_frame(&WireFrame::User(base_frame.clone()))
        .unwrap()
        .encode_utf16()
        .count();
    let pad = MAX_FRAME_CHARS - empty_len;
    let mut exact = base_frame.clone();
    exact.message.content = "x".repeat(pad);
    let encoded_exact = encode_wire_frame(&WireFrame::User(exact)).expect("exact 120k passes");
    assert_eq!(encoded_exact.encode_utf16().count(), MAX_FRAME_CHARS);

    let mut over = base_frame;
    over.message.content = "x".repeat(pad + 1);
    let over_err = encode_wire_frame(&WireFrame::User(over)).expect_err("120,001 rejected");
    assert_eq!(over_err.code(), "MESSAGE_TOO_LARGE");

    // All 6 ControlFrame variants encode + decode faithfully.
    let status_variants = [
        PeerMessageStatusKind::Held,
        PeerMessageStatusKind::Delivered,
        PeerMessageStatusKind::Denied,
        PeerMessageStatusKind::Expired,
        PeerMessageStatusKind::Dropped,
    ];
    let drop_reasons = [
        DropReason::RateLimited,
        DropReason::Duplicate,
        DropReason::HopLoop,
        DropReason::HopRunaway,
        DropReason::QueueFull,
    ];
    for (idx, status) in status_variants.iter().enumerate() {
        let cf = ControlFrame::PeerMessageStatus(PeerMessageStatus {
            status: *status,
            reason: "reason".to_owned(),
            from: "uds:/tmp/2.sock".to_owned(),
            orig_msg_id: "orig-1".to_owned(),
            status_detail: (*status == PeerMessageStatusKind::Expired)
                .then_some("refused".to_owned()),
            drop_reason: (*status == PeerMessageStatusKind::Dropped).then_some(drop_reasons[idx]),
            dropped_msg_ids: (*status == PeerMessageStatusKind::Dropped)
                .then_some(vec!["orig-1".to_owned()]),
            msg_v: 1,
            msg_id: format!("rec-{idx}"),
        });
        let s = encode_wire_frame(&WireFrame::Control(cf.clone())).unwrap();
        assert_eq!(decode_wire_frame(&s).unwrap(), WireFrame::Control(cf));
    }

    let notify = ControlFrame::NotifyWhenIdle(NotifyWhenIdle {
        from: "uds:/tmp/1.sock".to_owned(),
        from_mode: Some(FromMode::Bypass),
        msg_v: 1,
        msg_id: "n-1".to_owned(),
    });
    let idle = ControlFrame::PeerIdleNotice(PeerIdleNotice {
        orig_msg_id: "n-1".to_owned(),
        state: PeerIdleState::Exited,
        finished_at: 1_789_216_922_033.0,
        detail: Some("done".to_owned()),
        from: "uds:/tmp/2.sock".to_owned(),
        from_mode: Some(FromMode::Prompting),
        msg_v: 1,
        msg_id: "i-1".to_owned(),
    });
    let yield_req = ControlFrame::YieldArtifactReplies(YieldArtifactReplies {
        from: "uds:/tmp/1.sock".to_owned(),
        msg_id: "y-1".to_owned(),
        session_id: "s-1".to_owned(),
        slugs: vec!["slug-a".to_owned()],
        reason: YieldReason::Resume,
        sent_at: 1234.0,
        claimed_at: Some(1235.0),
        requester: Some(YieldRequester {
            cwd: Some("/tmp".to_owned()),
            tmux: None,
        }),
        msg_v: 1,
    });
    let yielded = ControlFrame::ArtifactRepliesYielded(ArtifactRepliesYielded {
        orig_msg_id: "y-1".to_owned(),
        yielded: Some("slug-a".to_owned()),
        not_held: None,
        refused: None,
        msg_v: 1,
        msg_id: "yd-1".to_owned(),
        from: Some("uds:/tmp/2.sock".to_owned()),
    });
    let unyield = ControlFrame::UnyieldArtifactReplies(UnyieldArtifactReplies {
        orig_msg_id: "y-1".to_owned(),
        slugs: vec!["slug-a".to_owned()],
        stopped: Some(true),
        msg_v: 1,
        msg_id: "uy-1".to_owned(),
        from: Some("uds:/tmp/1.sock".to_owned()),
    });
    for ctrl in [notify, idle, yield_req, yielded, unyield] {
        let encoded = encode_wire_frame(&WireFrame::Control(ctrl.clone())).unwrap();
        assert_eq!(
            decode_wire_frame(&encoded).unwrap(),
            WireFrame::Control(ctrl)
        );
    }

    // YieldReason .catch("claim") fallback on unrecognized string.
    let unknown_yield = r#"{"type":"control","action":"yield_artifact_replies","from":"uds:/a","msg_id":"y-2","session_id":"s","slugs":[],"reason":"unexpected","sent_at":1,"msgV":1}"#;
    let WireFrame::Control(ControlFrame::YieldArtifactReplies(parsed_y)) =
        decode_wire_frame(unknown_yield).unwrap()
    else {
        panic!("expected YieldArtifactReplies");
    };
    assert_eq!(parsed_y.reason, YieldReason::Claim);

    // Chunked LineDecoder + overflow + UTF-8 error recovery.
    let mut dec = LineDecoder::with_max_bytes(16);
    assert_eq!(dec.push_bytes(b"hel").unwrap(), Vec::<String>::new());
    assert_eq!(
        dec.push_bytes(b"lo\r\nworld\n").unwrap(),
        vec!["hello", "world"]
    );
    assert_eq!(
        dec.push_bytes(b"\xff\xfe\nok\n").unwrap_err(),
        LineDecodeError::InvalidUtf8
    );
    assert_eq!(dec.push_bytes(b"ok2\n").unwrap(), vec!["ok", "ok2"]);
    assert_eq!(
        dec.push_bytes(&[b'z'; 17]).unwrap_err(),
        LineDecodeError::BufferOverflow { max_bytes: 16 }
    );
    assert_eq!(dec.push_bytes(b"clean\n").unwrap(), vec!["clean"]);

    // InboundConnectionState Windows vs POSIX auth mismatch behavior.
    let [valid_auth, valid_msg] = encode_exchange_lines(
        &key.peer_token,
        &WireFrame::User(UserFrame {
            msg_v: 1,
            msg_id: "msg-9".to_owned(),
            msg_type: "user".to_owned(),
            message: UserMessage {
                role: "user".to_owned(),
                content: build_envelope(
                    &EnvelopeAttributes {
                        from: "uds:/tmp/sender.sock".to_owned(),
                        from_session: None,
                        hop_chain: None,
                        from_name: Some("alice".to_owned()),
                        from_mode: Some(FromMode::Bypass),
                    },
                    "ping",
                )
                .unwrap(),
            },
            priority: Priority::Next,
            from: "uds:/tmp/sender.sock".to_owned(),
            session_id: None,
            file_attachments: None,
        }),
    )
    .unwrap();
    let wrong_auth = encode_auth_line(&"0".repeat(32)).unwrap();

    let mut win = InboundConnectionState::new(key.peer_token.clone(), Platform::Windows);
    assert_eq!(
        win.feed_line(&wrong_auth),
        Some(InboundEvent::CloseUnauthorized)
    );
    assert!(win.is_closed());
    assert!(!win.is_authenticated());
    assert_eq!(win.feed_line(&valid_msg), None);

    let mut posix = InboundConnectionState::new(key.peer_token.clone(), Platform::Posix);
    assert_eq!(
        posix.feed_line(&wrong_auth),
        Some(InboundEvent::AuthMismatch)
    );
    assert!(!posix.is_closed());
    assert!(!posix.is_authenticated());
    let Some(InboundEvent::Message(msg)) = posix.feed_line(&valid_msg) else {
        panic!("POSIX tolerates foreign auth token and still decodes user frames");
    };
    assert_eq!(msg.body, "ping");

    let mut good_conn = InboundConnectionState::new(key.peer_token.clone(), Platform::Windows);
    assert_eq!(good_conn.feed_line(&valid_auth), None);
    assert!(good_conn.is_authenticated());
    assert_eq!(
        good_conn.feed_line(&valid_msg),
        Some(InboundEvent::Message(InboundMessage {
            from: Some("uds:/tmp/sender.sock".to_owned()),
            from_session: None,
            from_name: Some("alice".to_owned()),
            from_mode: Some(FromMode::Bypass),
            hop_chain: None,
            body: "ping".to_owned(),
            msg_id: "msg-9".to_owned(),
        }))
    );

    let payload = format_wire_payload(&[valid_auth, valid_msg]);
    assert!(payload.ends_with(b"\n"));
}

#[test]
fn paths_keyfile_registry_and_roster_match_spec() {
    assert_eq!(sessions_dir("/"), "/.claude/sessions");
    assert_eq!(sessions_dir("/home/u/"), "/home/u/.claude/sessions");
    assert!(pipe_namespace("/tmp/a").len() == 8);
    assert_ne!(pipe_namespace("/tmp/a"), pipe_namespace("/tmp/b"));
    assert_eq!(
        socket_dir_candidates(&PathConfig::default(), Some("/run/u")),
        vec!["/tmp/cc-socks", "/private/tmp/cc-socks", "/run/u/cc-socks"]
    );
    let win_pipe = socket_path_for_pid(
        777,
        &PathConfig {
            home_dir: None,
            socket_dir: Some("/tmp/s".to_owned()),
        },
        Platform::Windows,
    );
    assert_eq!(pid_from_socket_path(&win_pipe), 777);
    let posix_sock = socket_path_for_pid(777, &PathConfig::default(), Platform::Posix);
    assert_eq!(pid_from_socket_path(&posix_sock), 777);
    assert_eq!(
        registry_file_path(777, "/home/u"),
        "/home/u/.claude/sessions/777.json"
    );
    assert!(key_file_path(&posix_sock, "/home/u").ends_with(".key"));
    assert_eq!(is_registry_filename("777.json"), Some(777));
    assert_eq!(is_registry_filename("bad.json"), None);

    // Key file constant-time verification and validation.
    let key = sample_key();
    assert!(is_valid_peer_token(&key.peer_token));
    assert!(verify_peer_token(&key.peer_token, &key.peer_token));
    assert!(!verify_peer_token(&key.peer_token, &"f".repeat(32)));
    assert!(!verify_peer_token("SHORT", "SHORT"));
    let ser_key = serialize_key_file(&key).unwrap();
    assert!(ser_key.ends_with('\n'));
    assert_eq!(parse_key_file(&ser_key).unwrap(), key);
    assert!(
        parse_key_file(r#"{"peerToken":"UPPER","procStart":"x","pidDomain":"linux"}"#).is_err()
    );

    // Registry build, touch, unknown fields tolerance, and MAX_SAFE_INTEGER enforcement.
    let mut entry = build_registry_entry(NewRegistryEntryInput {
        pid: 500,
        session_id: "s-500".to_owned(),
        cwd: "/work".to_owned(),
        proc_start: "Sun Dec 13 12:00:00 2026".to_owned(),
        pid_domain: "linux".to_owned(),
        messaging_socket_path: "/tmp/cc-socks/500.sock".to_owned(),
        kind: SessionKind::Bg,
        name: Some("worker".to_owned()),
        now_ms: 1_000,
    });
    assert_eq!(entry.version, "cc-peer");
    assert_eq!(entry.cc_peer_version.as_deref(), Some(CC_PEER_VERSION));
    assert_eq!(entry.peer_protocol, 1);
    assert_eq!(
        entry.peer_features,
        vec![PeerFeature::NotifyIdle, PeerFeature::ReplyAcrossDefaultDirs]
    );
    assert_eq!(entry.name_source, Some(NameSource::User));
    assert_eq!(entry.name_since, Some(1_000));
    assert_eq!(entry.status, Some(PeerStatus::Idle));

    let touched = touch_registry_entry(&entry, 2_500);
    assert_eq!(touched.updated_at, 2_500);
    assert_eq!(touched.status_updated_at, Some(2_500));

    entry.status = None;
    entry.status_updated_at = Some(1_000);
    let touched_no_status = touch_registry_entry(&entry, 3_000);
    assert_eq!(touched_no_status.updated_at, 3_000);
    assert_eq!(touched_no_status.status_updated_at, Some(1_000));

    let serialized = serialize_registry_entry(&touched).unwrap();
    let with_extra = format!(
        "{},\"futureClaudeField\":true}}\n",
        serialized.trim_end().trim_end_matches('}')
    );
    let reparsed = parse_registry_entry(&with_extra).unwrap();
    assert_eq!(reparsed, touched);

    let bad_ts = serialized.replace("2500", &format!("{}", MAX_SAFE_INTEGER as u64 + 1));
    assert_eq!(
        parse_registry_entry(&bad_ts).unwrap_err().code(),
        "INVALID_REGISTRY_ENTRY"
    );

    // Roster admission checks all 5 rejection reasons + admission.
    let candidate = touched;
    let good_probe = RosterProbe {
        pid_alive: true,
        observed_lstart: Some("Sun Dec 13 12:00:00 2026".to_owned()),
        socket_reachable: true,
    };
    assert_eq!(
        check_roster_entry(&candidate, None, &good_probe),
        RosterVerdict::Admitted
    );
    let mut no_sock = candidate.clone();
    no_sock.messaging_socket_path.clear();
    assert_eq!(
        check_roster_entry(&no_sock, None, &good_probe),
        RosterVerdict::Rejected(RosterRejectionReason::NoSocket)
    );
    assert_eq!(
        check_roster_entry(&candidate, Some("/tmp/cc-socks/500.sock"), &good_probe),
        RosterVerdict::Rejected(RosterRejectionReason::OwnSocket)
    );
    assert_eq!(
        check_roster_entry(
            &candidate,
            None,
            &RosterProbe {
                pid_alive: false,
                ..good_probe.clone()
            }
        ),
        RosterVerdict::Rejected(RosterRejectionReason::PidDead)
    );
    assert_eq!(
        check_roster_entry(
            &candidate,
            None,
            &RosterProbe {
                observed_lstart: Some("Mon Dec 14 00:00:00 2026".to_owned()),
                ..good_probe.clone()
            }
        ),
        RosterVerdict::Rejected(RosterRejectionReason::ProcStartMismatch)
    );
    assert_eq!(
        check_roster_entry(
            &candidate,
            None,
            &RosterProbe {
                socket_reachable: false,
                ..good_probe.clone()
            }
        ),
        RosterVerdict::Rejected(RosterRejectionReason::SocketDead)
    );

    let candidates = [no_sock, candidate.clone()];
    let admitted = filter_roster(&candidates, None, |_| good_probe.clone());
    assert_eq!(admitted.len(), 1);

    let cfg = PathConfig::default();
    assert_eq!(
        resolve_peer_ref(
            &PeerRef::Pid(88),
            std::slice::from_ref(&candidate),
            &cfg,
            Platform::Posix
        )
        .unwrap(),
        "/tmp/cc-socks/88.sock"
    );
    assert_eq!(
        resolve_peer_ref(
            &PeerRef::Address("uds:/tmp/cc-socks/99.sock".to_owned()),
            &[],
            &cfg,
            Platform::Posix
        )
        .unwrap(),
        "/tmp/cc-socks/99.sock"
    );
    assert_eq!(
        resolve_peer_ref(
            &PeerRef::Name("worker".to_owned()),
            std::slice::from_ref(&candidate),
            &cfg,
            Platform::Posix
        )
        .unwrap(),
        "/tmp/cc-socks/500.sock"
    );
    assert_eq!(
        resolve_peer_ref(
            &PeerRef::Name("missing".to_owned()),
            &[],
            &cfg,
            Platform::Posix
        )
        .unwrap_err()
        .code(),
        "UNKNOWN_PEER"
    );
}

#[test]
fn pacer_dedup_hop_chain_and_inbound_guard_enforce_limits() {
    // 1. Pacer: 30 burst, 0.5/s refill, capacity cap 30, backward clock clamp.
    let mut pacer = Pacer::new(1_000, PacerConfig::default());
    assert_eq!(DEFAULT_BUCKET_CAPACITY, 30.0);
    assert_eq!(DEFAULT_REFILL_PER_SECOND, 0.5);
    for _ in 0..30 {
        assert_eq!(pacer.ms_until_next_token(1_000), 0);
        assert!(pacer.try_reserve(1_000));
    }
    assert!(!pacer.try_reserve(1_000));
    assert_eq!(pacer.ms_until_next_token(1_000), 2_000);
    // Refill after 1s -> 0.5 tokens, still needs 1,000ms.
    assert_eq!(pacer.ms_until_next_token(2_000), 1_000);
    // Backward clock movement must NOT drain tokens.
    let before = pacer.available_tokens(2_000);
    let after = pacer.available_tokens(500);
    assert!((after - before).abs() < f64::EPSILON);
    // After 200 seconds, capped at 30.
    assert_eq!(pacer.available_tokens(202_000), 30.0);

    // 2. DedupCache: keyed on (sender, body), expires at 30s, bounded senders.
    let mut dedup = DedupCache::new(DedupConfig {
        window_ms: 30_000,
        max_tracked_senders: 2,
    });
    assert_eq!(
        dedup.check_and_record("uds:/a", "hello", 10_000),
        DedupVerdict::Accept
    );
    assert_eq!(
        dedup.check_and_record("uds:/a", "hello", 25_000),
        DedupVerdict::Duplicate
    );
    // Different body from same sender accepted.
    assert_eq!(
        dedup.check_and_record("uds:/a", "different", 25_000),
        DedupVerdict::Accept
    );
    // Different sender with same body accepted.
    assert_eq!(
        dedup.check_and_record("uds:/b", "hello", 26_000),
        DedupVerdict::Accept
    );
    // Past 30_000ms window, same body accepted again.
    assert_eq!(
        dedup.check_and_record("uds:/a", "hello", 40_000),
        DedupVerdict::Accept
    );
    // Third distinct sender evicts oldest sender ("uds:/b") respecting cap=2.
    assert_eq!(
        dedup.check_and_record("uds:/c", "hi", 41_000),
        DedupVerdict::Accept
    );
    assert_eq!(dedup.tracked_sender_count(), 2);

    // 3. Hop-chain token & loop/runaway detection.
    let key = [0x42u8; 32];
    let tok_a = compute_hop_token(&key, "uds:/tmp/cc-socks/1.sock");
    let tok_a2 = compute_hop_token(&key, "uds:/tmp/cc-socks/1.sock");
    let tok_b = compute_hop_token(&key, "uds:/tmp/cc-socks/2.sock");
    assert_eq!(tok_a.len(), 24);
    assert_eq!(tok_a, tok_a2);
    assert_ne!(tok_a, tok_b);

    let cfg = HopGuardConfig::default();
    let self_tokens = vec![tok_a.clone()];
    let chain_9 = vec![tok_a.clone(); 9];
    assert_eq!(
        check_hop_chain(&chain_9, &self_tokens, &cfg),
        HopChainVerdict::Allow
    );
    let chain_10 = append_hop_token(&chain_9, &tok_a);
    assert_eq!(
        check_hop_chain(&chain_10, &self_tokens, &cfg),
        HopChainVerdict::Drop(DropReason::HopLoop)
    );
    let chain_29 = vec![tok_b; 29];
    assert_eq!(
        check_hop_chain(&chain_29, &self_tokens, &cfg),
        HopChainVerdict::Drop(DropReason::HopRunaway)
    );

    // 4. Unified InboundGuard + build_drop_receipt.
    let mut guard = InboundGuard::default();
    let mut receipt = None;
    for i in 0..31u64 {
        let body = format!("msg-{i}");
        match guard.check_inbound("uds:/sender", &body, &[], &self_tokens, 50_000) {
            Ok(()) => {}
            Err(reason) => {
                receipt = Some(build_drop_receipt(
                    "uds:/me".to_owned(),
                    "orig-30".to_owned(),
                    reason,
                    "r-30".to_owned(),
                    Some(vec!["orig-30".to_owned()]),
                ));
            }
        }
    }
    let rec = receipt.expect("31st burst message rate-limited");
    assert_eq!(rec.status, PeerMessageStatusKind::Dropped);
    assert_eq!(rec.drop_reason, Some(DropReason::RateLimited));
}

#[test]
fn client_state_and_alias_pool_ipc_cover_lifecycle_and_errors() {
    let own_key = sample_key();
    let target_key = PeerKeyFile {
        peer_token: generate_peer_token_hex(&[0xcd; 16]),
        proc_start: "Sun Dec 13 12:00:00 2026".to_owned(),
        pid_domain: "linux".to_owned(),
    };
    let uuid = format_uuid_v4(&[0x11; 16]);
    assert_eq!(uuid.len(), 36);
    assert_eq!(&uuid[14..15], "4");

    // Unstarted state refuses operations with NOT_STARTED.
    let mut unstarted = CcPeerState::unstarted(
        "/tmp/cc-socks/1.sock".to_owned(),
        Some("me".to_owned()),
        Some("sess-0".to_owned()),
        own_key.clone(),
        1_000,
    );
    assert_eq!(
        unstarted
            .prepare_send(
                "/tmp/cc-socks/2.sock",
                &target_key,
                "hi",
                &SendOptions::default(),
                uuid.clone(),
                1_000,
            )
            .unwrap_err()
            .code(),
        "NOT_STARTED"
    );

    let mut peer = CcPeerState::started(
        "/tmp/cc-socks/1.sock".to_owned(),
        Some("me".to_owned()),
        Some("sess-0".to_owned()),
        own_key,
        1_000,
    )
    .expect("started state");

    // DefaultBypass vs Unattested mode.
    let ex_default = peer
        .prepare_send(
            "/tmp/cc-socks/2.sock",
            &target_key,
            "hello world",
            &SendOptions::default(),
            uuid.clone(),
            1_000,
        )
        .unwrap();
    assert_eq!(ex_default.wait_ms, 0);
    let WireFrame::User(u1) = decode_wire_frame(&ex_default.lines[1]).unwrap() else {
        panic!("expected user frame");
    };
    assert_eq!(
        parse_envelope(&u1.message.content).unwrap().from_mode,
        Some(FromMode::Bypass)
    );

    let ex_unattested = peer
        .prepare_send(
            "/tmp/cc-socks/2.sock",
            &target_key,
            "hold me",
            &SendOptions {
                from_mode: FromModeOption::Unattested,
                ..SendOptions::default()
            },
            format_uuid_v4(&[0x22; 16]),
            1_000,
        )
        .unwrap();
    let WireFrame::User(u2) = decode_wire_frame(&ex_unattested.lines[1]).unwrap() else {
        panic!("expected user frame");
    };
    assert_eq!(parse_envelope(&u2.message.content).unwrap().from_mode, None);

    let sub = peer
        .prepare_subscribe_idle(
            "/tmp/cc-socks/2.sock",
            &target_key,
            format_uuid_v4(&[0x33; 16]),
        )
        .unwrap();
    assert!(matches!(
        decode_wire_frame(&sub.lines[1]).unwrap(),
        WireFrame::Control(ControlFrame::NotifyWhenIdle(_))
    ));

    peer.stop();
    assert!(!peer.is_running());
    assert_eq!(
        peer.prepare_subscribe_idle("/tmp/cc-socks/2.sock", &target_key, "id".into())
            .unwrap_err()
            .code(),
        "NOT_STARTED"
    );

    // Strict AliasSendTarget rejects multi-key objects.
    assert!(
        decode_alias_command(
            r#"{"type":"send","requestId":"r1","target":{"pid":1,"name":"x"},"body":"hi"}"#
        )
        .is_err()
    );
    let cmd = AliasCommand::Send {
        request_id: "r1".to_owned(),
        target: AliasSendTarget::from(&PeerRef::Name("target".to_owned())),
        body: "hi".to_owned(),
    };
    assert_eq!(
        decode_alias_command(&encode_alias_command(&cmd).unwrap()).unwrap(),
        cmd
    );
    let ev_failed = AliasEvent::SendFailed {
        request_id: "r1".to_owned(),
        code: "UNKNOWN_PEER".to_owned(),
        message: "missing".to_owned(),
    };
    assert_eq!(
        decode_alias_event(&encode_alias_event(&ev_failed).unwrap()).unwrap(),
        ev_failed
    );

    // AliasPoolState lifecycle: deduped ensure, queued send before Started, reply, exit & retire.
    let mut pool = AliasPoolState::new(PathConfig {
        home_dir: Some("/home/u".to_owned()),
        socket_dir: Some("/tmp/s".to_owned()),
    });
    let eff1 = pool.ensure("alice", 1);
    assert_eq!(eff1.len(), 1);
    assert!(matches!(
        eff1[0],
        AliasPoolEffect::SpawnWorker { ref alias, .. } if alias == "alice"
    ));
    // Second concurrent ensure while starting emits zero duplicate spawns.
    assert!(pool.ensure("alice", 2).is_empty());
    // Queued send before Started emits nothing yet.
    assert!(
        pool.send(
            "alice",
            PeerRef::Pid(99),
            "reply body".to_owned(),
            "req-1".to_owned()
        )
        .is_empty()
    );

    let started_effs = pool.handle_worker_event("alice", AliasEvent::Started);
    assert_eq!(pool.active_aliases(), vec!["alice"]);
    assert_eq!(
        started_effs,
        vec![
            AliasPoolEffect::EnsureReady {
                caller_id: 1,
                alias: "alice".to_owned(),
            },
            AliasPoolEffect::EnsureReady {
                caller_id: 2,
                alias: "alice".to_owned(),
            },
            AliasPoolEffect::SendToWorker {
                alias: "alice".to_owned(),
                command: AliasCommand::Send {
                    request_id: "req-1".to_owned(),
                    target: AliasSendTarget::Pid(agent_comms_cc_peer::AliasPidTarget { pid: 99 }),
                    body: "reply body".to_owned(),
                },
            },
        ]
    );
    // Already-active ensure resolves immediately.
    assert_eq!(
        pool.ensure("alice", 3),
        vec![AliasPoolEffect::EnsureReady {
            caller_id: 3,
            alias: "alice".to_owned(),
        }]
    );

    let reply_effs = pool.handle_worker_event(
        "alice",
        AliasEvent::Message {
            from: Some("uds:/tmp/s/99.sock".to_owned()),
            from_session: None,
            from_name: Some("target".to_owned()),
            from_mode: Some(FromMode::Bypass),
            hop_chain: None,
            body: "yes!".to_owned(),
            msg_id: "m-in".to_owned(),
        },
    );
    assert_eq!(
        reply_effs,
        vec![AliasPoolEffect::InboundAliasMessage(AliasMessage {
            alias: "alice".to_owned(),
            message: InboundMessage {
                from: Some("uds:/tmp/s/99.sock".to_owned()),
                from_session: None,
                from_name: Some("target".to_owned()),
                from_mode: Some(FromMode::Bypass),
                hop_chain: None,
                body: "yes!".to_owned(),
                msg_id: "m-in".to_owned(),
            },
        })]
    );

    let sent_effs = pool.handle_worker_event(
        "alice",
        AliasEvent::Sent {
            request_id: "req-1".to_owned(),
            msg_id: "m-out".to_owned(),
        },
    );
    assert_eq!(
        sent_effs,
        vec![AliasPoolEffect::SendSucceeded {
            request_id: "req-1".to_owned(),
            msg_id: "m-out".to_owned(),
        }]
    );

    // Retire while starting -> stops immediately when Started arrives.
    pool.ensure("bob", 10);
    assert!(pool.retire("bob").is_empty());
    let bob_started = pool.handle_worker_event("bob", AliasEvent::Started);
    assert_eq!(
        bob_started,
        vec![
            AliasPoolEffect::EnsureReady {
                caller_id: 10,
                alias: "bob".to_owned(),
            },
            AliasPoolEffect::SendToWorker {
                alias: "bob".to_owned(),
                command: AliasCommand::Stop,
            },
        ]
    );
    assert_eq!(pool.active_aliases(), vec!["alice"]);

    // Crash while starting vs crash while sending.
    pool.ensure("carol", 20);
    pool.send("carol", PeerRef::Pid(1), "hi".into(), "req-carol".into());
    let carol_crash = pool.handle_worker_exit("carol", Some(1));
    assert!(carol_crash.iter().any(|e| matches!(
        e,
        AliasPoolEffect::EnsureFailed { caller_id: 20, err } if err.code() == "ALIAS_START_FAILED"
    )));
    assert!(carol_crash.iter().any(|e| matches!(
        e,
        AliasPoolEffect::SendFailed { request_id, err } if request_id == "req-carol" && err.code() == "ALIAS_START_FAILED"
    )));

    pool.send(
        "alice",
        PeerRef::Pid(1),
        "in flight".into(),
        "req-a2".into(),
    );
    let alice_crash = pool.handle_worker_exit("alice", None);
    assert!(alice_crash.iter().any(|e| matches!(
        e,
        AliasPoolEffect::SendFailed { request_id, err } if request_id == "req-a2" && err.code() == "ALIAS_SEND_FAILED"
    )));
    assert!(alice_crash.contains(&AliasPoolEffect::AliasExited {
        alias: "alice".to_owned(),
    }));
    assert!(pool.active_aliases().is_empty());

    // Ensure HashMap import compiles cleanly via a small lookup verification.
    let mut dummy_map: HashMap<&str, CcPeerError> = HashMap::new();
    dummy_map.insert("ok", CcPeerError::NoLiveInbox("none".to_owned()));
    assert_eq!(dummy_map["ok"].code(), "NO_LIVE_INBOX");
}
