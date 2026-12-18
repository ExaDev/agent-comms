//! Shared UDPv4 socket configuration (`SO_REUSEADDR`, `SO_REUSEPORT`, broadcast,
//! and loopback multicast) isolated to the native `agent-comms` binary (`#517`).

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;

/// Binds a non-blocking UDPv4 socket on `0.0.0.0:port` with address/port reuse
/// (`SO_REUSEADDR` and, on Unix, `SO_REUSEPORT`) and broadcast enabled (`SO_BROADCAST`).
///
/// Matches Node's `dgram.createSocket({ type: "udp4", reuseAddr: true })` followed
/// by `socket.bind(port)` and `socket.setBroadcast(true)`.
///
/// # Errors
///
/// Returns any underlying socket creation, option, bind, or Tokio conversion I/O error.
pub fn bind_shared_udp_v4(port: u16) -> io::Result<UdpSocket> {
    let socket = create_reusable_bound_udp_v4(port)?;
    UdpSocket::from_std(std::net::UdpSocket::from(socket))
}

/// Binds a shared UDPv4 first-contact socket on `0.0.0.0:port` and attempts to
/// join `multicast_group` on `127.0.0.1` (`IP_MULTICAST_IF = 127.0.0.1`,
/// `IP_MULTICAST_LOOP = true`).
///
/// Loopback multicast failure is returned separately rather than failing the bind
/// so callers can report it via `on_error` and keep operating on broadcast.
///
/// # Errors
///
/// Returns an error if creating, binding, configuring broadcast, or wrapping the
/// UDP socket itself fails.
pub fn bind_first_contact_udp_v4(
    port: u16,
    multicast_group: Ipv4Addr,
) -> io::Result<(UdpSocket, Option<io::Error>)> {
    let socket = create_reusable_bound_udp_v4(port)?;
    let multicast_err = (|| -> io::Result<()> {
        socket.join_multicast_v4(&multicast_group, &Ipv4Addr::LOCALHOST)?;
        socket.set_multicast_if_v4(&Ipv4Addr::LOCALHOST)?;
        socket.set_multicast_loop_v4(true)?;
        Ok(())
    })()
    .err();
    let udp = UdpSocket::from_std(std::net::UdpSocket::from(socket))?;
    Ok((udp, multicast_err))
}

/// Binds an ephemeral (`0.0.0.0:0`) non-blocking UDPv4 send socket, optionally
/// enabling `SO_BROADCAST`.
///
/// # Errors
///
/// Returns any underlying socket creation, option, bind, or Tokio conversion I/O error.
pub fn bind_ephemeral_udp_v4(enable_broadcast: bool) -> io::Result<UdpSocket> {
    bind_ephemeral_udp_v4_multicast(enable_broadcast, false)
}

/// Binds an ephemeral (`0.0.0.0:0`) non-blocking UDPv4 send socket, optionally
/// enabling `SO_BROADCAST` and loopback multicast (`IP_MULTICAST_IF = 127.0.0.1`,
/// `IP_MULTICAST_LOOP = true`).
///
/// Loopback multicast configuration is best-effort so hosts without a loopback multicast
/// route still send UDP broadcast cleanly.
///
/// # Errors
///
/// Returns any underlying socket creation, broadcast option, bind, or Tokio conversion I/O error.
pub fn bind_ephemeral_udp_v4_multicast(
    enable_broadcast: bool,
    enable_loopback_multicast: bool,
) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())?;
    if enable_broadcast {
        socket.set_broadcast(true)?;
    }
    if enable_loopback_multicast {
        let _ = socket.set_multicast_if_v4(&Ipv4Addr::LOCALHOST);
        let _ = socket.set_multicast_loop_v4(true);
    }
    UdpSocket::from_std(std::net::UdpSocket::from(socket))
}

fn create_reusable_bound_udp_v4(port: u16) -> io::Result<Socket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port).into())?;
    socket.set_broadcast(true)?;
    Ok(socket)
}
