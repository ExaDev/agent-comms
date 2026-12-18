//! Bounded HTTP body parsing, streaming SSE bodies, timeouts, and response builders.

use std::convert::Infallible;
use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderName, HeaderValue, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame, Incoming};
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// Default maximum time allowed for one non-streaming HTTP request/body (30 seconds).
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;

/// Streaming SSE response body backed by an unbounded/bounded Tokio mpsc channel and
/// invoking an optional teardown callback on drop (including abrupt client disconnect).
pub struct SseBodyStream {
    rx: mpsc::UnboundedReceiver<Bytes>,
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl SseBodyStream {
    /// Wraps `rx` with a cleanup closure run once when the HTTP response body drops.
    #[must_use]
    pub fn new(
        rx: mpsc::UnboundedReceiver<Bytes>,
        on_drop: impl FnOnce() + Send + 'static,
    ) -> Self {
        Self {
            rx,
            on_drop: Some(Box::new(on_drop)),
        }
    }
}

impl fmt::Debug for SseBodyStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SseBodyStream").finish_non_exhaustive()
    }
}

impl Drop for SseBodyStream {
    fn drop(&mut self) {
        if let Some(cb) = self.on_drop.take() {
            cb();
        }
    }
}

impl Body for SseBodyStream {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Hyper HTTP response body supporting both buffered responses and long-lived SSE streams.
#[derive(Debug)]
pub enum WebBody {
    Full(Full<Bytes>),
    Stream(SseBodyStream),
}

impl WebBody {
    #[must_use]
    pub fn empty() -> Self {
        Self::Full(Full::new(Bytes::new()))
    }
}

impl Body for WebBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match &mut *self {
            Self::Full(full) => Pin::new(full).poll_frame(cx),
            Self::Stream(stream) => Pin::new(stream).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Full(full) => full.is_end_stream(),
            Self::Stream(_) => false,
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            Self::Full(full) => full.size_hint(),
            Self::Stream(_) => hyper::body::SizeHint::default(),
        }
    }
}

#[derive(Debug)]
enum WebResponseBody {
    Bytes(Vec<u8>),
    Stream(SseBodyStream),
}

/// Neutral HTTP response returned by handlers before conversion into `hyper::Response`.
#[derive(Debug)]
pub struct WebResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    body: WebResponseBody,
}

impl WebResponse {
    /// Creates a response with `Content-Type` and `body`.
    #[must_use]
    pub fn bytes(status: u16, content_type: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![("content-type".to_owned(), content_type.to_owned())],
            body: WebResponseBody::Bytes(body),
        }
    }

    /// Creates a UTF-8 text response.
    #[must_use]
    pub fn text(status: u16, content_type: &str, body: impl Into<String>) -> Self {
        Self::bytes(status, content_type, body.into().into_bytes())
    }

    /// Creates a JSON response serialised with `serde_json`.
    #[must_use]
    pub fn json(status: u16, value: &Value) -> Self {
        let bytes = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
        Self::bytes(status, "application/json; charset=utf-8", bytes)
    }

    /// Creates an empty-body status response (for `204 No Content`, `302 Found`, `304`, etc.).
    #[must_use]
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: WebResponseBody::Bytes(Vec::new()),
        }
    }

    /// Creates a `302` / `30x` redirect response with a `Location` header.
    #[must_use]
    pub fn redirect(status: u16, location: impl Into<String>) -> Self {
        Self {
            status,
            headers: vec![("location".to_owned(), location.into())],
            body: WebResponseBody::Bytes(Vec::new()),
        }
    }

    /// Creates a `200 OK` server-sent events streaming response.
    #[must_use]
    pub fn sse(stream: SseBodyStream) -> Self {
        Self {
            status: 200,
            headers: vec![
                (
                    "content-type".to_owned(),
                    "text/event-stream; charset=utf-8".to_owned(),
                ),
                ("cache-control".to_owned(), "no-store".to_owned()),
                ("connection".to_owned(), "keep-alive".to_owned()),
                ("x-accel-buffering".to_owned(), "no".to_owned()),
            ],
            body: WebResponseBody::Stream(stream),
        }
    }

    /// Returns the buffered body slice when this is a non-streaming response.
    #[must_use]
    pub fn body_bytes(&self) -> Option<&[u8]> {
        match &self.body {
            WebResponseBody::Bytes(b) => Some(b.as_slice()),
            WebResponseBody::Stream(_) => None,
        }
    }

    /// Appends or replaces a response header.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let name = name.into();
        let value = value.into();
        if let Some((_, existing)) = self
            .headers
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(&name))
        {
            *existing = value;
        } else {
            self.headers.push((name, value));
        }
        self
    }

    /// Converts into a `hyper::Response`, adding `X-Content-Type-Options: nosniff`
    /// and stripping body bytes cleanly when handling `HEAD`.
    #[must_use]
    pub fn into_hyper_response(self, is_head: bool) -> hyper::Response<WebBody> {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut builder = hyper::Response::builder().status(status);
        let mut saw_nosniff = false;
        let mut saw_content_length = false;

        for (name, value) in &self.headers {
            if name.eq_ignore_ascii_case("x-content-type-options") {
                saw_nosniff = true;
            }
            if name.eq_ignore_ascii_case("content-length") {
                saw_content_length = true;
            }
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                builder = builder.header(hn, hv);
            }
        }

        if !saw_nosniff {
            builder = builder.header("x-content-type-options", "nosniff");
        }

        let hyper_body = match self.body {
            WebResponseBody::Bytes(bytes) => {
                if !saw_content_length && self.status != 204 && self.status != 304 {
                    builder = builder.header("content-length", bytes.len().to_string());
                }
                if is_head {
                    WebBody::empty()
                } else {
                    WebBody::Full(Full::new(Bytes::from(bytes)))
                }
            }
            WebResponseBody::Stream(stream) => {
                if is_head {
                    WebBody::empty()
                } else {
                    WebBody::Stream(stream)
                }
            }
        };

        builder
            .body(hyper_body)
            .unwrap_or_else(|_| hyper::Response::new(WebBody::empty()))
    }
}

/// Failure reading a bounded HTTP request body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodyReadError {
    TooLarge { max_bytes: usize },
    TimedOut,
    InvalidBody(String),
}

impl BodyReadError {
    /// Formats the canonical HTTP error response for a body read failure.
    #[must_use]
    pub fn into_response(self) -> WebResponse {
        match self {
            Self::TooLarge { max_bytes } => WebResponse::json(
                413,
                &json!({ "error": format!("Request body exceeds {max_bytes} bytes") }),
            )
            .with_header("connection", "close"),
            Self::TimedOut => WebResponse::json(408, &json!({ "error": "Request timed out" }))
                .with_header("connection", "close"),
            Self::InvalidBody(_) => {
                WebResponse::json(400, &json!({ "error": "Invalid request body" }))
            }
        }
    }
}

/// Returns the HTTP `408 Request Timeout` wire bytes written directly when `hyper` times
/// out reading request headers before any handler ran.
pub(crate) const RAW_HEADER_TIMEOUT_RESPONSE: &[u8] = b"HTTP/1.1 408 Request Timeout\r\n\
Content-Type: application/json; charset=utf-8\r\n\
X-Content-Type-Options: nosniff\r\n\
Connection: close\r\n\
Content-Length: 29\r\n\
\r\n\
{\"error\":\"Request timed out\"}";

/// Collects an HTTP request body enforcing both `max_bytes` and a single total deadline `timeout_ms`.
///
/// # Errors
///
/// Returns [`BodyReadError::TooLarge`] immediately if `Content-Length` or accumulated chunks exceed
/// `max_bytes`, [`BodyReadError::TimedOut`] if the body stream does not finish within `timeout_ms`,
/// or [`BodyReadError::InvalidBody`] if reading the stream fails.
pub async fn read_bounded_body(
    mut body: Incoming,
    content_length: Option<u64>,
    max_bytes: usize,
    timeout_ms: u64,
) -> Result<Vec<u8>, BodyReadError> {
    if let Some(declared) = content_length
        && declared > max_bytes as u64
    {
        return Err(BodyReadError::TooLarge { max_bytes });
    }

    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms.max(1));
    let mut out = Vec::with_capacity(
        content_length
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
            .min(max_bytes),
    );

    loop {
        let next = tokio::time::timeout_at(deadline, body.frame()).await;
        match next {
            Err(_) => return Err(BodyReadError::TimedOut),
            Ok(None) => return Ok(out),
            Ok(Some(Err(err))) => return Err(BodyReadError::InvalidBody(err.to_string())),
            Ok(Some(Ok(frame))) => {
                if let Ok(chunk) = frame.into_data() {
                    if out.len().saturating_add(chunk.len()) > max_bytes {
                        return Err(BodyReadError::TooLarge { max_bytes });
                    }
                    out.extend_from_slice(&chunk);
                }
            }
        }
    }
}
