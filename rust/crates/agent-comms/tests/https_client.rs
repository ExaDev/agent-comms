//! Real-socket TLS, redirect, limit, version-drift, and keyserver integration tests for
//! `agent_comms::https_client` and `agent_comms::version_check` (`#520`).

mod common;

use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_comms::https_client::{
    HttpsClient, HttpsClientError, HttpsRequestOptions, fetch_pgp_public_key_by_fingerprint_from,
};
use agent_comms::mesh::{NativeMeshCallbacks, NativeMeshConfig, NativeMeshNode};
use agent_comms::std_host::StdHost;
use agent_comms::version_check::{
    VersionDriftChecker, VersionDriftCheckerOptions, fetch_latest_published_version,
};
use agent_comms::web::hyper_rt::{TokioHyperIo, TokioTimer};
use agent_comms_core::identity::generate_identity;
use agent_comms_core::ordered_json::hex_encode_lower;
use agent_comms_core::tool::CommsContext;
use agent_comms_types::{CommsAction, Visibility};
use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use rustls::ServerConfig;
use rustls::crypto::ring;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;

use common::{GeneratedCa, GeneratedLeaf};

struct TlsTestServer {
    port: u16,
    task: JoinHandle<()>,
}

impl Drop for TlsTestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn spawn_tls_server<F, Fut>(leaf: &GeneratedLeaf, handler: F) -> TlsTestServer
where
    F: Fn(Request<Incoming>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response<Full<Bytes>>> + Send + 'static,
{
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());
    let mut server_config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("safe TLS versions")
        .with_no_client_auth()
        .with_single_cert(vec![leaf.rustls_cert()], leaf.rustls_key())
        .expect("valid leaf cert and key");
    server_config.alpn_protocols = vec![b"http/1.1".to_vec()];

    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local TLS listener");
    let port = listener.local_addr().expect("listener local_addr").port();
    let handler = Arc::new(handler);

    let task = tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let _ = tcp.set_nodelay(true);
            let acceptor = acceptor.clone();
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let Ok(tls_stream) = acceptor.accept(tcp).await else {
                    return;
                };
                let svc = service_fn(move |req| {
                    let h = Arc::clone(&handler);
                    async move { Ok::<_, hyper::Error>(h(req).await) }
                });
                let _ = http1::Builder::new()
                    .timer(TokioTimer)
                    .serve_connection(TokioHyperIo::new(tls_stream), svc)
                    .await;
            });
        }
    });

    TlsTestServer { port, task }
}

fn text_response(status: StatusCode, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Full::new(body.into()))
        .expect("build text response")
}

fn json_response(status: StatusCode, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(Full::new(body.into()))
        .expect("build json response")
}

async fn wait_until<F>(mut pred: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if pred() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn default_webpki_roots_client_rejects_local_ca() {
    let ca = GeneratedCa::generate("agent-comms-untrusted-local-ca");
    let leaf = ca.sign_leaf("localhost", &["localhost"], &[Ipv4Addr::LOCALHOST]);
    let server = spawn_tls_server(&leaf, |_| async { text_response(StatusCode::OK, "ok") }).await;

    let default_client = HttpsClient::new().expect("HttpsClient::new");
    let err = default_client
        .get(
            &format!("https://127.0.0.1:{}/ok", server.port),
            &HttpsRequestOptions::default(),
        )
        .await
        .expect_err("default Mozilla roots must reject private local CA");
    assert!(
        matches!(err, HttpsClientError::Tls(_)),
        "expected HttpsClientError::Tls, got {err:?}"
    );
}

#[tokio::test]
async fn trusted_ca_verifies_ip_and_localhost_and_rejects_mismatch_and_http() {
    type CapturedHeaders = Arc<Mutex<Vec<(Option<String>, Option<String>)>>>;

    let ca = GeneratedCa::generate("agent-comms-test-ca");
    let valid_leaf = ca.sign_leaf(
        "agent-comms-test-leaf",
        &["localhost"],
        &[Ipv4Addr::LOCALHOST],
    );
    let captured_headers: CapturedHeaders = Arc::new(Mutex::new(Vec::new()));
    let hits = Arc::new(AtomicUsize::new(0));

    let captured_ref = Arc::clone(&captured_headers);
    let hits_ref = Arc::clone(&hits);
    let valid_server = spawn_tls_server(&valid_leaf, move |req| {
        hits_ref.fetch_add(1, Ordering::SeqCst);
        let ua = req
            .headers()
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let accept = req
            .headers()
            .get(http::header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        captured_ref.lock().unwrap().push((ua, accept));
        async { text_response(StatusCode::OK, "hello tls") }
    })
    .await;

    let trusted = HttpsClient::with_root_certs(ca.root_store()).expect("trusted client");
    let opts = HttpsRequestOptions {
        accept: Some("application/json".to_owned()),
        ..HttpsRequestOptions::default()
    };

    // Plain http:// must be rejected before attempting any socket connection.
    let insecure = trusted
        .get(&format!("http://127.0.0.1:{}/ok", valid_server.port), &opts)
        .await
        .expect_err("http:// must fail");
    assert!(matches!(insecure, HttpsClientError::InsecureScheme(_)));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let ip_resp = trusted
        .get(
            &format!("https://127.0.0.1:{}/ok", valid_server.port),
            &opts,
        )
        .await
        .expect("127.0.0.1 request succeeds");
    assert_eq!(ip_resp.status, 200);
    assert_eq!(ip_resp.text().unwrap(), "hello tls");

    let localhost_resp = trusted
        .get(
            &format!("https://localhost:{}/ok", valid_server.port),
            &opts,
        )
        .await
        .expect("localhost request succeeds");
    assert_eq!(localhost_resp.status, 200);
    assert_eq!(localhost_resp.text().unwrap(), "hello tls");

    {
        let recorded = captured_headers.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        for (ua, accept) in recorded.iter() {
            assert!(
                ua.as_deref().is_some_and(|s| s.starts_with("agent-comms/")),
                "expected agent-comms/ User-Agent, got {ua:?}"
            );
            assert_eq!(accept.as_deref(), Some("application/json"));
        }
    }

    // Wrong hostname SAN signed by the same trusted CA must be rejected.
    let wrong_leaf = ca.sign_leaf("wrong-leaf", &["wrong.example"], &[]);
    let wrong_server = spawn_tls_server(&wrong_leaf, |_| async {
        text_response(StatusCode::OK, "no")
    })
    .await;
    let err = trusted
        .get(
            &format!("https://localhost:{}/ok", wrong_server.port),
            &opts,
        )
        .await
        .expect_err("wrong SAN hostname must fail verification");
    assert!(
        matches!(err, HttpsClientError::Tls(_)),
        "expected HttpsClientError::Tls, got {err:?}"
    );
}

#[tokio::test]
async fn redirect_handling_enforces_https_and_hop_limit() {
    let ca = GeneratedCa::generate("agent-comms-redirect-ca");
    let leaf = ca.sign_leaf("localhost", &["localhost"], &[Ipv4Addr::LOCALHOST]);
    let port_slot: Arc<Mutex<u16>> = Arc::new(Mutex::new(0));
    let port_ref = Arc::clone(&port_slot);

    let server = spawn_tls_server(&leaf, move |req| {
        let port = *port_ref.lock().unwrap();
        let path = req.uri().path().to_owned();
        async move {
            match path.as_str() {
                "/rel-1" => Response::builder()
                    .status(StatusCode::FOUND)
                    .header(http::header::LOCATION, "/final")
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "/abs-1" => Response::builder()
                    .status(StatusCode::TEMPORARY_REDIRECT)
                    .header(
                        http::header::LOCATION,
                        format!("https://127.0.0.1:{port}/final"),
                    )
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                "/final" => text_response(StatusCode::OK, "arrived"),
                "/downgrade" => Response::builder()
                    .status(StatusCode::FOUND)
                    .header(
                        http::header::LOCATION,
                        format!("http://127.0.0.1:{port}/plain"),
                    )
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
                p if p.starts_with("/hop-") => {
                    let n: usize = p.trim_start_matches("/hop-").parse().unwrap_or(99);
                    if n < 6 {
                        Response::builder()
                            .status(StatusCode::FOUND)
                            .header(http::header::LOCATION, format!("/hop-{}", n + 1))
                            .body(Full::new(Bytes::new()))
                            .unwrap()
                    } else {
                        text_response(StatusCode::OK, "too far")
                    }
                }
                _ => text_response(StatusCode::NOT_FOUND, "missing"),
            }
        }
    })
    .await;
    *port_slot.lock().unwrap() = server.port;

    let client = HttpsClient::with_root_certs(ca.root_store()).expect("trusted client");
    let opts = HttpsRequestOptions::default();

    let rel = client
        .get(&format!("https://127.0.0.1:{}/rel-1", server.port), &opts)
        .await
        .expect("relative redirect passes");
    assert_eq!(rel.status, 200);
    assert_eq!(rel.text().unwrap(), "arrived");

    let abs = client
        .get(&format!("https://127.0.0.1:{}/abs-1", server.port), &opts)
        .await
        .expect("absolute HTTPS redirect passes");
    assert_eq!(abs.status, 200);
    assert_eq!(abs.text().unwrap(), "arrived");

    let loop_err = client
        .get(&format!("https://127.0.0.1:{}/hop-0", server.port), &opts)
        .await
        .expect_err("6 redirect hops must exceed max 5");
    assert_eq!(loop_err, HttpsClientError::TooManyRedirects(5));

    let downgrade_err = client
        .get(
            &format!("https://127.0.0.1:{}/downgrade", server.port),
            &opts,
        )
        .await
        .expect_err("HTTPS->HTTP downgrade redirect must be refused");
    assert!(matches!(
        downgrade_err,
        HttpsClientError::InsecureRedirect(_)
    ));
}

#[tokio::test]
async fn response_size_limit_and_timeout_enforced() {
    let ca = GeneratedCa::generate("agent-comms-limits-ca");
    let leaf = ca.sign_leaf("localhost", &["localhost"], &[Ipv4Addr::LOCALHOST]);
    let server = spawn_tls_server(&leaf, |req| {
        let path = req.uri().path().to_owned();
        async move {
            match path.as_str() {
                "/exact" => text_response(StatusCode::OK, vec![b'a'; 128]),
                "/over" => text_response(StatusCode::OK, vec![b'b'; 129]),
                "/slow" => {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    text_response(StatusCode::OK, "slow ok")
                }
                _ => text_response(StatusCode::NOT_FOUND, "none"),
            }
        }
    })
    .await;

    let client = HttpsClient::with_root_certs(ca.root_store()).expect("trusted client");
    let size_opts = HttpsRequestOptions {
        max_response_bytes: 128,
        ..HttpsRequestOptions::default()
    };

    let exact = client
        .get(
            &format!("https://127.0.0.1:{}/exact", server.port),
            &size_opts,
        )
        .await
        .expect("exact max_response_bytes succeeds");
    assert_eq!(exact.body.len(), 128);

    let too_large = client
        .get(
            &format!("https://127.0.0.1:{}/over", server.port),
            &size_opts,
        )
        .await
        .expect_err("max_response_bytes + 1 must fail");
    assert_eq!(too_large, HttpsClientError::BodyTooLarge(128));

    let timeout_opts = HttpsRequestOptions {
        timeout_ms: 80,
        ..HttpsRequestOptions::default()
    };
    let timed_out = client
        .get(
            &format!("https://127.0.0.1:{}/slow", server.port),
            &timeout_opts,
        )
        .await
        .expect_err("slow route must time out");
    assert_eq!(timed_out, HttpsClientError::Timeout);
}

#[tokio::test]
async fn fetch_latest_published_version_parses_valid_and_soft_fails_errors() {
    let ca = GeneratedCa::generate("agent-comms-npm-ca");
    let leaf = ca.sign_leaf("localhost", &["localhost"], &[Ipv4Addr::LOCALHOST]);
    let server = spawn_tls_server(&leaf, |req| {
        let path = req.uri().path().to_owned();
        async move {
            match path.as_str() {
                "/valid" => json_response(
                    StatusCode::OK,
                    r#"{"name":"agent-comms","version":"9.8.7"}"#,
                ),
                "/err500" => text_response(StatusCode::INTERNAL_SERVER_ERROR, "boom"),
                "/err404" => text_response(StatusCode::NOT_FOUND, "missing"),
                "/bad-json" => json_response(StatusCode::OK, "{not json"),
                "/missing" => json_response(StatusCode::OK, r#"{"name":"agent-comms"}"#),
                "/non-string" => json_response(StatusCode::OK, r#"{"version":123}"#),
                "/slow" => {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    json_response(StatusCode::OK, r#"{"version":"9.9.9"}"#)
                }
                _ => text_response(StatusCode::NOT_FOUND, "none"),
            }
        }
    })
    .await;

    let trusted = HttpsClient::with_root_certs(ca.root_store()).expect("trusted client");
    let base = format!("https://127.0.0.1:{}", server.port);

    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&format!("{base}/valid")), None).await,
        Some("9.8.7".to_owned())
    );
    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&format!("{base}/err500")), None).await,
        None
    );
    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&format!("{base}/err404")), None).await,
        None
    );
    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&format!("{base}/bad-json")), None).await,
        None
    );
    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&format!("{base}/missing")), None).await,
        None
    );
    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&format!("{base}/non-string")), None).await,
        None
    );
    assert_eq!(
        fetch_latest_published_version(&trusted, Some(&format!("{base}/slow")), Some(50)).await,
        None
    );

    let untrusted = HttpsClient::new().expect("default client");
    assert_eq!(
        fetch_latest_published_version(&untrusted, Some(&format!("{base}/valid")), None).await,
        None
    );
}

#[tokio::test]
async fn fetch_pgp_public_key_by_fingerprint_normalises_and_formats_errors() {
    let ca = GeneratedCa::generate("agent-comms-vks-ca");
    let leaf = ca.sign_leaf("localhost", &["localhost"], &[Ipv4Addr::LOCALHOST]);
    let armored =
        "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmDMEtest\n-----END PGP PUBLIC KEY BLOCK-----\n";
    let requested_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let paths_ref = Arc::clone(&requested_paths);

    let server = spawn_tls_server(&leaf, move |req| {
        let path = req.uri().path().to_owned();
        paths_ref.lock().unwrap().push(path.clone());
        async move {
            if path == "/vks/v1/by-fingerprint/AABBCCDDEEFF0011" {
                text_response(StatusCode::OK, armored)
            } else {
                text_response(StatusCode::NOT_FOUND, "not found")
            }
        }
    })
    .await;

    let trusted = HttpsClient::with_root_certs(ca.root_store()).expect("trusted client");
    let base = format!("https://127.0.0.1:{}/vks/v1/by-fingerprint/", server.port);

    let fetched = fetch_pgp_public_key_by_fingerprint_from(&trusted, &base, "aabb:ccdd eeff 0011")
        .await
        .expect("VKS lookup succeeds");
    assert_eq!(fetched, armored);

    let err = fetch_pgp_public_key_by_fingerprint_from(&trusted, &base, "aa:bb cc:dd ee:ff 99:99")
        .await
        .expect_err("404 must fail with formatted keyserver error");
    assert!(err.contains("Keyserver lookup for fingerprint"), "{err}");
    assert!(err.contains("AABBCCDDEEFF9999"), "{err}");
    assert!(err.contains("HTTP 404"), "{err}");

    let seen = requested_paths.lock().unwrap();
    assert_eq!(
        seen.as_slice(),
        [
            "/vks/v1/by-fingerprint/AABBCCDDEEFF0011",
            "/vks/v1/by-fingerprint/AABBCCDDEEFF9999",
        ]
    );
}

#[tokio::test]
async fn version_drift_checker_lifecycle_over_real_https() {
    let ca = GeneratedCa::generate("agent-comms-drift-ca");
    let leaf = ca.sign_leaf("localhost", &["localhost"], &[Ipv4Addr::LOCALHOST]);
    let mode = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let mode_ref = Arc::clone(&mode);
    let req_ref = Arc::clone(&requests);

    let server = spawn_tls_server(&leaf, move |_| {
        req_ref.fetch_add(1, Ordering::SeqCst);
        let cur_mode = mode_ref.load(Ordering::SeqCst);
        async move {
            match cur_mode {
                0 => json_response(StatusCode::OK, r#"{"version":"2.0.0"}"#),
                1 => text_response(StatusCode::INTERNAL_SERVER_ERROR, "unavailable"),
                _ => json_response(StatusCode::OK, r#"{"version":"2.1.0"}"#),
            }
        }
    })
    .await;

    let trusted = Arc::new(HttpsClient::with_root_certs(ca.root_store()).expect("trusted"));
    let checker = VersionDriftChecker::new(VersionDriftCheckerOptions {
        current_version: "1.0.0".to_owned(),
        interval_ms: 40,
        fetcher: None,
        https_client: Some(trusted),
        registry_url: Some(format!("https://127.0.0.1:{}/latest", server.port)),
    })
    .expect("construct VersionDriftChecker");

    assert_eq!(checker.get_newer_version_if_any(), None);
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    checker.start();
    checker.start(); // idempotent

    wait_until(
        || checker.get_newer_version_if_any().as_deref() == Some("2.0.0"),
        "initial 2.0.0 drift detection",
    )
    .await;

    // Failure status preserves cached result.
    mode.store(1, Ordering::SeqCst);
    let count_at_err = requests.load(Ordering::SeqCst);
    wait_until(
        || requests.load(Ordering::SeqCst) >= count_at_err + 2,
        "recurring ticks while server returns 500",
    )
    .await;
    assert_eq!(checker.get_newer_version_if_any().as_deref(), Some("2.0.0"));

    // Recovered newer tag updates cache on next tick.
    mode.store(2, Ordering::SeqCst);
    wait_until(
        || checker.get_newer_version_if_any().as_deref() == Some("2.1.0"),
        "updated 2.1.0 drift detection",
    )
    .await;

    checker.stop();
    checker.stop(); // idempotent
    tokio::time::sleep(Duration::from_millis(30)).await;
    let count_after_stop = requests.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert_eq!(
        requests.load(Ordering::SeqCst),
        count_after_stop,
        "stopped checker must issue zero additional requests"
    );
}

#[tokio::test]
async fn native_mesh_node_surfaces_version_drift_in_whoami_and_fetches_keyserver() {
    let ca = GeneratedCa::generate("agent-comms-node-ca");
    let leaf = ca.sign_leaf("localhost", &["localhost"], &[Ipv4Addr::LOCALHOST]);
    let armored =
        "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nmDMEnodeVks\n-----END PGP PUBLIC KEY BLOCK-----\n";

    let server = spawn_tls_server(&leaf, move |req| {
        let path = req.uri().path().to_owned();
        async move {
            match path.as_str() {
                "/npm/latest" => json_response(StatusCode::OK, r#"{"version":"2.5.0"}"#),
                "/vks/v1/by-fingerprint/ABCD12" => text_response(StatusCode::OK, armored),
                _ => text_response(StatusCode::NOT_FOUND, "missing"),
            }
        }
    })
    .await;

    let trusted = Arc::new(HttpsClient::with_root_certs(ca.root_store()).expect("trusted"));
    let checker = Arc::new(
        VersionDriftChecker::new(VersionDriftCheckerOptions {
            current_version: "1.0.0".to_owned(),
            interval_ms: 60_000,
            fetcher: None,
            https_client: Some(Arc::clone(&trusted)),
            registry_url: Some(format!("https://127.0.0.1:{}/npm/latest", server.port)),
        })
        .expect("checker"),
    );
    checker.start();
    wait_until(
        || checker.get_newer_version_if_any().as_deref() == Some("2.5.0"),
        "node drift checker populates 2.5.0",
    )
    .await;

    let host = StdHost::new();
    let identity = generate_identity(&host).expect("identity");
    let agent_id = hex_encode_lower(&identity.device_id);
    let mut cfg = NativeMeshConfig::new(identity);
    cfg.agent_comms_version = "1.0.0".to_owned();
    cfg.https_client = Some(Arc::clone(&trusted));
    cfg.pgp_keyserver_base_url = Some(format!(
        "https://127.0.0.1:{}/vks/v1/by-fingerprint",
        server.port
    ));
    cfg.version_checker = Some(Arc::clone(&checker));

    let node = NativeMeshNode::new(cfg, NativeMeshCallbacks::default()).expect("node");
    let ctx = CommsContext {
        agent_id,
        harness: "native-test".to_owned(),
        cwd: "/tmp".to_owned(),
        pid: std::process::id(),
    };

    let reg = node
        .execute_comms_action(
            &ctx,
            CommsAction::Register {
                name: "https-tester".to_owned(),
                visibility: Visibility::Visible,
                tags: vec![],
            },
        )
        .await;
    assert!(!reg.is_error, "register failed: {}", reg.content);

    let whoami = node.execute_comms_action(&ctx, CommsAction::Whoami).await;
    assert!(!whoami.is_error, "whoami failed: {}", whoami.content);
    assert!(whoami.content.contains("1.0.0"), "{}", whoami.content);
    assert!(whoami.content.contains("2.5.0"), "{}", whoami.content);

    let fetched = node
        .fetch_pgp_public_key_by_fingerprint("ab:cd 12")
        .await
        .expect("node keyserver lookup succeeds");
    assert_eq!(fetched, armored);

    checker.stop();
    node.shutdown().await;
}
