//! Native HTTPS client (rustls + `webpki-roots` + hyper HTTP/1.1) and OpenPGP keyserver fetch (`#520`).

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use agent_comms_core::pgp_keyserver::{
    KEYSERVER_BASE_URL, finish_keyserver_response, prepare_keyserver_request_with_base,
};
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Request};
use http_body_util::{BodyExt, Empty};
use hyper::client::conn::http1;
use rustls::crypto::ring;
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::web::hyper_rt::TokioHyperIo;

/// Default total request timeout across DNS, TLS, redirects, and body reads (10 seconds).
pub const DEFAULT_HTTPS_TIMEOUT_MS: u64 = 10_000;

/// Default maximum response payload buffered into memory (1 MiB).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 1_048_576;

/// Default maximum HTTP redirect hops followed for a single request.
pub const MAX_HTTPS_REDIRECTS: usize = 5;

const DEFAULT_HTTPS_PORT: u16 = 443;

/// Failures returned by [`HttpsClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpsClientError {
    InvalidUrl(String),
    InsecureScheme(String),
    InsecureRedirect(String),
    TooManyRedirects(usize),
    Timeout,
    Connect(String),
    Tls(String),
    Http(String),
    BodyTooLarge(usize),
    InvalidUtf8(String),
}

impl fmt::Display for HttpsClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(msg) => write!(f, "invalid HTTPS URL: {msg}"),
            Self::InsecureScheme(url) => write!(f, "refusing non-HTTPS URL: {url}"),
            Self::InsecureRedirect(loc) => {
                write!(f, "refusing redirect to non-HTTPS location: {loc}")
            }
            Self::TooManyRedirects(limit) => write!(f, "exceeded {limit} HTTPS redirects"),
            Self::Timeout => write!(f, "HTTPS request timed out"),
            Self::Connect(msg) => write!(f, "HTTPS TCP connection failed: {msg}"),
            Self::Tls(msg) => write!(f, "HTTPS TLS handshake/setup failed: {msg}"),
            Self::Http(msg) => write!(f, "HTTPS protocol error: {msg}"),
            Self::BodyTooLarge(limit) => write!(f, "HTTPS response body exceeds {limit} bytes"),
            Self::InvalidUtf8(msg) => write!(f, "HTTPS response body is not valid UTF-8: {msg}"),
        }
    }
}

impl std::error::Error for HttpsClientError {}

/// Response returned by [`HttpsClient::get`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpsResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl HttpsResponse {
    /// Returns `true` when `status` is in `200..300`.
    #[must_use]
    pub const fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }

    /// Decodes the response body strictly as UTF-8.
    ///
    /// # Errors
    ///
    /// Returns [`HttpsClientError::InvalidUtf8`] when `body` contains non-UTF-8 bytes.
    pub fn text(&self) -> Result<String, HttpsClientError> {
        std::str::from_utf8(&self.body)
            .map(str::to_owned)
            .map_err(|e| HttpsClientError::InvalidUtf8(e.to_string()))
    }
}

/// Per-request deadline, response size limit, redirect cap, and optional `Accept` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpsRequestOptions {
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub max_redirects: usize,
    pub accept: Option<String>,
}

impl Default for HttpsRequestOptions {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_HTTPS_TIMEOUT_MS,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            max_redirects: MAX_HTTPS_REDIRECTS,
            accept: None,
        }
    }
}

/// Shared rustls-backed HTTP/1.1 HTTPS client pinning Mozilla WebPKI root certificates.
#[derive(Clone, Debug)]
pub struct HttpsClient {
    tls_config: Arc<ClientConfig>,
}

impl HttpsClient {
    /// Builds a client trusting `webpki_roots::TLS_SERVER_ROOTS` exclusively (no OS cert store).
    ///
    /// # Errors
    ///
    /// Returns [`HttpsClientError::Tls`] if the `ring` crypto provider fails to initialise.
    pub fn new() -> Result<Self, HttpsClientError> {
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Self::with_root_certs(roots)
    }

    /// Builds a client verifying server chains against an explicit `RootCertStore`.
    ///
    /// # Errors
    ///
    /// Returns [`HttpsClientError::Tls`] if building the rustls `ClientConfig` fails.
    pub fn with_root_certs(roots: RootCertStore) -> Result<Self, HttpsClientError> {
        #[allow(deprecated)]
        let provider = Arc::new(ring::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| HttpsClientError::Tls(e.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            tls_config: Arc::new(config),
        })
    }

    /// Performs an HTTPS GET request enforcing timeout, TLS verification, redirect bounds, and
    /// response body size limits across all hops.
    ///
    /// # Errors
    ///
    /// Returns [`HttpsClientError`] on malformed/non-HTTPS URLs, insecure redirects, redirect
    /// loops, timeouts, TCP/TLS/HTTP errors, or oversized response bodies.
    pub async fn get(
        &self,
        url: &str,
        options: &HttpsRequestOptions,
    ) -> Result<HttpsResponse, HttpsClientError> {
        let timeout = Duration::from_millis(options.timeout_ms.max(1));
        tokio::time::timeout(timeout, self.get_inner(url, options))
            .await
            .map_err(|_| HttpsClientError::Timeout)?
    }

    async fn get_inner(
        &self,
        initial_url: &str,
        options: &HttpsRequestOptions,
    ) -> Result<HttpsResponse, HttpsClientError> {
        let mut current_url = initial_url.to_owned();
        let mut redirects = 0usize;

        loop {
            let parsed = parse_https_url(&current_url)?;
            let resp = self.send_single_get(&parsed, options).await?;

            let is_redirect = matches!(resp.status, 301 | 302 | 303 | 307 | 308);
            if is_redirect && let Some(loc_val) = resp.headers.get(http::header::LOCATION) {
                let loc_str = loc_val
                    .to_str()
                    .map_err(|e| HttpsClientError::Http(format!("invalid Location header: {e}")))?;
                if redirects >= options.max_redirects {
                    return Err(HttpsClientError::TooManyRedirects(options.max_redirects));
                }
                current_url = resolve_redirect(&parsed, loc_str)?;
                redirects += 1;
                continue;
            }
            return Ok(resp);
        }
    }

    async fn send_single_get(
        &self,
        parsed: &ParsedHttpsUrl,
        options: &HttpsRequestOptions,
    ) -> Result<HttpsResponse, HttpsClientError> {
        let tcp = TcpStream::connect((parsed.host.as_str(), parsed.port))
            .await
            .map_err(|e| HttpsClientError::Connect(e.to_string()))?;
        let _ = tcp.set_nodelay(true);

        let server_name = ServerName::try_from(parsed.host.clone())
            .map_err(|e| HttpsClientError::Tls(format!("invalid TLS server name: {e}")))?;
        let connector = TlsConnector::from(Arc::clone(&self.tls_config));
        let tls_stream = connector
            .connect(server_name, tcp)
            .await
            .map_err(|e| HttpsClientError::Tls(e.to_string()))?;

        let (mut sender, conn) = http1::handshake(TokioHyperIo::new(tls_stream))
            .await
            .map_err(|e| HttpsClientError::Http(e.to_string()))?;
        tokio::spawn(async move {
            let _ = conn.await;
        });

        let user_agent = format!("agent-comms/{}", crate::OWN_PACKAGE_VERSION);
        let mut builder = Request::builder()
            .method(http::Method::GET)
            .uri(parsed.path_and_query.as_str())
            .header(http::header::HOST, parsed.host_header.as_str())
            .header(http::header::USER_AGENT, user_agent.as_str())
            .header(http::header::CONNECTION, "close");
        if let Some(accept) = options.accept.as_deref() {
            let val = HeaderValue::from_str(accept)
                .map_err(|e| HttpsClientError::Http(format!("invalid Accept header: {e}")))?;
            builder = builder.header(http::header::ACCEPT, val);
        }
        let req = builder
            .body(Empty::<Bytes>::new())
            .map_err(|e| HttpsClientError::Http(e.to_string()))?;

        let res = sender
            .send_request(req)
            .await
            .map_err(|e| HttpsClientError::Http(e.to_string()))?;

        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let mut incoming = res.into_body();
        let mut body = Vec::new();
        while let Some(frame_res) = incoming.frame().await {
            let frame = frame_res.map_err(|e| HttpsClientError::Http(e.to_string()))?;
            if let Ok(chunk) = frame.into_data() {
                if body.len().saturating_add(chunk.len()) > options.max_response_bytes {
                    return Err(HttpsClientError::BodyTooLarge(options.max_response_bytes));
                }
                body.extend_from_slice(&chunk);
            }
        }

        Ok(HttpsResponse {
            status,
            headers,
            body,
        })
    }
}

/// Fetches the armored OpenPGP public key for `fingerprint` from the default OpenPGP VKS server.
///
/// # Errors
///
/// Returns an error if the HTTPS request fails or returns a non-2xx HTTP status.
pub async fn fetch_pgp_public_key_by_fingerprint(
    client: &HttpsClient,
    fingerprint: &str,
) -> Result<String, String> {
    fetch_pgp_public_key_by_fingerprint_from(client, KEYSERVER_BASE_URL, fingerprint).await
}

/// Fetches the armored OpenPGP public key for `fingerprint` from an explicit VKS `base_url`.
///
/// # Errors
///
/// Returns an error if the HTTPS request fails, returns invalid UTF-8, or responds non-2xx.
pub async fn fetch_pgp_public_key_by_fingerprint_from(
    client: &HttpsClient,
    base_url: &str,
    fingerprint: &str,
) -> Result<String, String> {
    let req = prepare_keyserver_request_with_base(base_url, fingerprint);
    let resp = client
        .get(&req.url, &HttpsRequestOptions::default())
        .await
        .map_err(|err| {
            format!(
                "Keyserver lookup for fingerprint {} failed: {err}",
                req.segment
            )
        })?;
    let body = resp.text().map_err(|err| {
        format!(
            "Keyserver lookup for fingerprint {} failed: {err}",
            req.segment
        )
    })?;
    finish_keyserver_response(&req.segment, resp.is_success(), resp.status, body)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedHttpsUrl {
    host: String,
    port: u16,
    authority: String,
    host_header: String,
    path_and_query: String,
}

fn parse_https_url(raw: &str) -> Result<ParsedHttpsUrl, HttpsClientError> {
    if raw.is_empty() || raw.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err(HttpsClientError::InvalidUrl(raw.to_owned()));
    }
    let Some((scheme, rest)) = raw.split_once("://") else {
        return Err(HttpsClientError::InvalidUrl(format!(
            "missing scheme in '{raw}'"
        )));
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(HttpsClientError::InsecureScheme(raw.to_owned()));
    }

    let without_fragment = rest.split_once('#').map_or(rest, |(before, _)| before);
    let (authority, path_and_query) = match without_fragment.find(['/', '?']) {
        Some(idx) => {
            let (auth, pq) = without_fragment.split_at(idx);
            let normalised_pq = if pq.starts_with('?') {
                format!("/{pq}")
            } else {
                pq.to_owned()
            };
            (auth, normalised_pq)
        }
        None => (without_fragment, "/".to_owned()),
    };

    if authority.is_empty() || authority.contains('@') {
        return Err(HttpsClientError::InvalidUrl(format!(
            "invalid authority in '{raw}'"
        )));
    }

    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6_host, suffix)) = after_open.split_once(']') else {
            return Err(HttpsClientError::InvalidUrl(format!(
                "unclosed IPv6 literal in '{raw}'"
            )));
        };
        if ipv6_host.is_empty() {
            return Err(HttpsClientError::InvalidUrl(format!(
                "empty IPv6 host in '{raw}'"
            )));
        }
        let port = if suffix.is_empty() {
            DEFAULT_HTTPS_PORT
        } else if let Some(port_str) = suffix.strip_prefix(':') {
            parse_port(port_str, raw)?
        } else {
            return Err(HttpsClientError::InvalidUrl(format!(
                "unexpected authority suffix in '{raw}'"
            )));
        };
        (ipv6_host.to_owned(), port)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return Err(HttpsClientError::InvalidUrl(format!(
                "invalid host in '{raw}'"
            )));
        }
        (h.to_owned(), parse_port(port_str, raw)?)
    } else {
        (authority.to_owned(), DEFAULT_HTTPS_PORT)
    };

    let host_bracketed = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let host_header = if port == DEFAULT_HTTPS_PORT {
        host_bracketed
    } else {
        format!("{host_bracketed}:{port}")
    };

    Ok(ParsedHttpsUrl {
        host,
        port,
        authority: authority.to_owned(),
        host_header,
        path_and_query,
    })
}

fn parse_port(port_str: &str, full_url: &str) -> Result<u16, HttpsClientError> {
    let port = port_str
        .parse::<u16>()
        .map_err(|_| HttpsClientError::InvalidUrl(format!("invalid port in '{full_url}'")))?;
    if port == 0 {
        return Err(HttpsClientError::InvalidUrl(format!(
            "port 0 not allowed in '{full_url}'"
        )));
    }
    Ok(port)
}

fn resolve_redirect(base: &ParsedHttpsUrl, raw_location: &str) -> Result<String, HttpsClientError> {
    let trimmed = raw_location.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control()) {
        return Err(HttpsClientError::InvalidUrl(format!(
            "invalid redirect Location '{raw_location}'"
        )));
    }
    let loc = trimmed
        .split_once('#')
        .map_or(trimmed, |(before, _)| before);

    if let Some((scheme, _)) = loc.split_once("://") {
        if !scheme.eq_ignore_ascii_case("https") {
            return Err(HttpsClientError::InsecureRedirect(trimmed.to_owned()));
        }
        return Ok(loc.to_owned());
    }
    let scheme_prefix = loc.split(['/', '?']).next().unwrap_or("");
    if let Some((scheme, _)) = scheme_prefix.split_once(':')
        && !scheme.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return Err(HttpsClientError::InsecureRedirect(trimmed.to_owned()));
    }
    if loc.starts_with("//") {
        return Ok(format!("https:{loc}"));
    }
    if loc.starts_with('/') {
        return Ok(format!("https://{}{loc}", base.authority));
    }

    let (base_path, _) = base
        .path_and_query
        .split_once('?')
        .unwrap_or((&base.path_and_query, ""));
    if loc.starts_with('?') {
        return Ok(format!("https://{}{base_path}{loc}", base.authority));
    }

    let (rel_path, rel_query) = loc
        .split_once('?')
        .map_or((loc, None), |(p, q)| (p, Some(q)));
    let base_dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    let combined = format!("{base_dir}{rel_path}");
    let mut stack: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = stack.pop();
            }
            s => stack.push(s),
        }
    }
    let resolved_path = format!("/{}", stack.join("/"));
    match rel_query {
        Some(q) => Ok(format!("https://{}{resolved_path}?{q}", base.authority)),
        None => Ok(format!("https://{}{resolved_path}", base.authority)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parser_enforces_https_and_ipv6_authorities() {
        let parsed = parse_https_url("https://registry.npmjs.org/agent-comms/latest").unwrap();
        assert_eq!(parsed.host, "registry.npmjs.org");
        assert_eq!(parsed.port, 443);
        assert_eq!(parsed.host_header, "registry.npmjs.org");
        assert_eq!(parsed.path_and_query, "/agent-comms/latest");

        let v6 = parse_https_url("https://[::1]:8443?ping=1#frag").unwrap();
        assert_eq!(v6.host, "::1");
        assert_eq!(v6.port, 8443);
        assert_eq!(v6.host_header, "[::1]:8443");
        assert_eq!(v6.path_and_query, "/?ping=1");

        assert!(matches!(
            parse_https_url("http://example.com/a"),
            Err(HttpsClientError::InsecureScheme(_))
        ));
    }

    #[test]
    fn redirect_resolver_blocks_downgrade_and_resolves_relative_paths() {
        let base = parse_https_url("https://example.test:8443/v1/dir/item?a=1").unwrap();
        assert_eq!(
            resolve_redirect(&base, "/other?x=2").unwrap(),
            "https://example.test:8443/other?x=2"
        );
        assert_eq!(
            resolve_redirect(&base, "../next?b=3").unwrap(),
            "https://example.test:8443/v1/next?b=3"
        );
        assert_eq!(
            resolve_redirect(&base, "//cdn.example.test/pkg").unwrap(),
            "https://cdn.example.test/pkg"
        );
        assert!(matches!(
            resolve_redirect(&base, "http://example.test/plain"),
            Err(HttpsClientError::InsecureRedirect(_))
        ));
        assert!(matches!(
            resolve_redirect(&base, "HTTP:foo"),
            Err(HttpsClientError::InsecureRedirect(_))
        ));
        assert!(matches!(
            resolve_redirect(&base, "javascript:alert(1)"),
            Err(HttpsClientError::InsecureRedirect(_))
        ));
    }
}
