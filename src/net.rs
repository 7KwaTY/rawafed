// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Sockets tied to one line. This is what makes a connection leave through a chosen network
//! instead of the system's default route (and what keeps our own traffic out of the tunnel).
use crate::core::Line;
use socket2::{Domain, Protocol, SockAddr, Socket, TcpKeepalive, Type};
use std::{
    io,
    net::{SocketAddr, SocketAddrV4},
    time::Duration,
};
use tokio::net::{TcpSocket, TcpStream, UdpSocket};

#[cfg(windows)]
fn tie(s: &Socket, line: &Line) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{setsockopt, IPPROTO_IP, IP_UNICAST_IF, SOCKET};
    // For IPv4 this option wants the interface index in network byte order.
    let idx = line.ad.index.to_be();
    let r = unsafe { setsockopt(s.as_raw_socket() as SOCKET, IPPROTO_IP, IP_UNICAST_IF, &idx as *const u32 as *const u8, 4) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn tie(s: &Socket, line: &Line) -> io::Result<()> {
    s.bind_device(Some(line.ad.id.as_bytes()))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn tie(_: &Socket, _: &Line) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn local(line: &Line) -> SockAddr {
    SocketAddrV4::new(line.ad.ip, 0).into()
}

pub async fn tcp(line: &Line, dst: SocketAddr, limit: Duration) -> io::Result<TcpStream> {
    if !dst.is_ipv4() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let s = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    tie(&s, line)?;
    s.bind(&local(line))?;
    s.set_tcp_nodelay(true)?;
    let _ = s.set_tcp_keepalive(&TcpKeepalive::new().with_time(Duration::from_secs(45)).with_interval(Duration::from_secs(10)));
    s.set_nonblocking(true)?;
    let s = TcpSocket::from_std_stream(s.into());
    tokio::select! {
        r = tokio::time::timeout(limit, s.connect(dst)) => r.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?,
        _ = line.gone.cancelled() => Err(io::ErrorKind::NetworkDown.into()),
    }
}

pub fn udp(line: &Line) -> io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    tie(&s, line)?;
    s.bind(&local(line))?;
    let _ = s.set_recv_buffer_size(1 << 20);
    let _ = s.set_send_buffer_size(1 << 20);
    s.set_nonblocking(true)?;
    UdpSocket::from_std(s.into())
}
