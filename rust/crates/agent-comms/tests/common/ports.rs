use std::sync::atomic::{AtomicU16, Ordering};

/// A free port below the ranges Linux, macOS and Windows give to a listener on port 0. A test that binds a port later than it picks it would lose one from those to any listener opened in between.
pub fn port_no_system_hands_out() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    const FIRST: u16 = 20_000;
    const PORTS: u16 = 10_000;
    let start = u16::try_from(std::process::id() % u32::from(PORTS)).expect("below PORTS");
    loop {
        let port = FIRST + (start + NEXT.fetch_add(1, Ordering::Relaxed)) % PORTS;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}
