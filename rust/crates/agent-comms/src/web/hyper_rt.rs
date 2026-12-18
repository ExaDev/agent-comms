//! Safe `hyper::rt` and Tokio I/O/timer bridges without `unsafe`.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use hyper::rt::{Read, ReadBuf, ReadBufCursor, Sleep, Timer, Write};
use socket2::SockRef;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf as TokioReadBuf};
use tokio::net::TcpStream;

/// Shared wrapper around a Tokio `TcpStream` that implements `hyper::rt::{Read, Write}`
/// safely via stack buffers (`ReadBufCursor::put_slice`) and tracks whether partial
/// request bytes arrived since the previous server response.
#[derive(Clone)]
pub struct SharedTcpIo {
    stream: Arc<TcpStream>,
    read_since_last_write: Arc<AtomicBool>,
    served_any_response: Arc<AtomicBool>,
}

impl SharedTcpIo {
    /// Creates a new adapter around an accepted TCP socket.
    #[must_use]
    pub fn new(stream: TcpStream) -> Self {
        Self {
            stream: Arc::new(stream),
            read_since_last_write: Arc::new(AtomicBool::new(false)),
            served_any_response: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Returns a cloned handle to the underlying `TcpStream`.
    #[must_use]
    pub fn stream(&self) -> Arc<TcpStream> {
        Arc::clone(&self.stream)
    }

    /// Consumes this wrapper and returns the underlying `TcpStream` handle.
    #[must_use]
    pub fn into_stream(self) -> Arc<TcpStream> {
        self.stream
    }

    /// Returns `true` when the peer sent bytes after the last completed write,
    /// OR when no response has ever been written yet on this connection.
    #[must_use]
    pub fn should_write_timeout_response(&self) -> bool {
        self.read_since_last_write.load(Ordering::Acquire)
            || !self.served_any_response.load(Ordering::Acquire)
    }
}

impl Read for SharedTcpIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let mut scratch = [0u8; 8192];
        loop {
            let max = buf.remaining().min(scratch.len());
            if max == 0 {
                return Poll::Ready(Ok(()));
            }
            match self.stream.try_read(&mut scratch[..max]) {
                Ok(0) => return Poll::Ready(Ok(())),
                Ok(n) => {
                    self.read_since_last_write.store(true, Ordering::Release);
                    buf.put_slice(&scratch[..n]);
                    return Poll::Ready(Ok(()));
                }
                Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => {
                    ready!(self.stream.poll_read_ready(cx))?;
                }
                Err(err) => return Poll::Ready(Err(err)),
            }
        }
    }
}

impl Write for SharedTcpIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            match self.stream.try_write(buf) {
                Ok(n) => {
                    if n > 0 {
                        self.read_since_last_write.store(false, Ordering::Release);
                        self.served_any_response.store(true, Ordering::Release);
                    }
                    return Poll::Ready(Ok(n));
                }
                Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => {
                    ready!(self.stream.poll_write_ready(cx))?;
                }
                Err(err) => return Poll::Ready(Err(err)),
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match SockRef::from(&*self.stream).shutdown(std::net::Shutdown::Write) {
            Ok(()) => Poll::Ready(Ok(())),
            Err(ref err) if err.kind() == io::ErrorKind::NotConnected => Poll::Ready(Ok(())),
            Err(err) => Poll::Ready(Err(err)),
        }
    }
}

/// Safe adapter turning any `hyper::rt::{Read, Write}` (such as `hyper::upgrade::Upgraded`)
/// into a `tokio::io::{AsyncRead, AsyncWrite}` stream.
pub struct HyperIo<T> {
    inner: T,
}

impl<T> HyperIo<T> {
    /// Wraps a `hyper::rt` stream.
    #[must_use]
    pub const fn new(inner: T) -> Self {
        Self { inner }
    }
}

impl<T: Read + Unpin> AsyncRead for HyperIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut TokioReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut scratch = [0u8; 4096];
        let max = buf.remaining().min(scratch.len());
        if max == 0 {
            return Poll::Ready(Ok(()));
        }
        let mut hbuf = ReadBuf::new(&mut scratch[..max]);
        ready!(Pin::new(&mut self.inner).poll_read(cx, hbuf.unfilled()))?;
        let n = hbuf.filled().len();
        buf.put_slice(&scratch[..n]);
        Poll::Ready(Ok(()))
    }
}

impl<T: Write + Unpin> AsyncWrite for HyperIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// `hyper::rt::Timer` backed by `tokio::time::sleep`.
#[derive(Clone, Debug, Default)]
pub struct TokioTimer;

struct TokioSleep(Pin<Box<tokio::time::Sleep>>);

impl Future for TokioSleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.0.as_mut().poll(cx)
    }
}

impl Sleep for TokioSleep {}

impl Timer for TokioTimer {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Sleep>> {
        Box::pin(TokioSleep(Box::pin(tokio::time::sleep(duration))))
    }

    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Sleep>> {
        Box::pin(TokioSleep(Box::pin(tokio::time::sleep_until(
            tokio::time::Instant::from_std(deadline),
        ))))
    }
}

/// Safe adapter turning any `tokio::io::{AsyncRead, AsyncWrite}` stream (such as
/// `tokio_rustls::client::TlsStream<TcpStream>`) into a `hyper::rt::{Read, Write}` stream
/// without `unsafe`.
#[derive(Debug)]
pub struct TokioHyperIo<T> {
    inner: T,
}

impl<T> TokioHyperIo<T> {
    /// Wraps an async Tokio stream for use with `hyper::client`.
    #[must_use]
    pub const fn new(inner: T) -> Self {
        Self { inner }
    }
}

impl<T: AsyncRead + Unpin> Read for TokioHyperIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let mut scratch = [0u8; 8192];
        let max = buf.remaining().min(scratch.len());
        if max == 0 {
            return Poll::Ready(Ok(()));
        }
        let mut rbuf = TokioReadBuf::new(&mut scratch[..max]);
        ready!(Pin::new(&mut self.inner).poll_read(cx, &mut rbuf))?;
        let filled = rbuf.filled();
        if !filled.is_empty() {
            buf.put_slice(filled);
        }
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> Write for TokioHyperIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
