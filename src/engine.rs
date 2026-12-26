// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! The system-wide part: a virtual adapter takes over the default route, every connection of every
//! program ends here, and each one is opened again on the line that `Core::open` picks.
use crate::{
    core::{Conn, Core},
    dns, net, proc,
};
use anyhow::{Context as _, Result};
use ipstack::{IpStack, IpStackConfig, IpStackStream, IpStackTcpStream, IpStackUdpStream, TcpConfig, TcpOptions};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpStream, UdpSocket},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;
use tun_rs::{AsyncDevice, DeviceBuilder};

pub const TUN_NAME: &str = "Rawafed";
pub const TUN_IP: Ipv4Addr = Ipv4Addr::new(198, 18, 77, 1);
/// Name server announced on the virtual adapter. Queries to it are answered by `dns::ask`.
pub const TUN_DNS: Ipv4Addr = Ipv4Addr::new(198, 18, 77, 2);
const MTU: u16 = 9000;
/// Always the same, so Windows sees one known network instead of a new one at every start.
#[cfg_attr(not(windows), allow(dead_code))]
pub const TUN_GUID: u128 = 0x7261_7761_6665_6400_4d65_7267_6564_0001;

pub struct Running {
    stop: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    pub async fn stop(self) {
        self.stop.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.task).await;
    }
    pub fn alive(&self) -> bool {
        !self.task.is_finished()
    }
}

pub async fn start(core: Arc<Core>) -> Result<Running> {
    let dev = tokio::task::spawn_blocking(open_device).await??;
    let mut tcp = TcpConfig::default();
    tcp.timeout = Duration::from_secs(4 * 3600);
    tcp.max_unacked_bytes = 1 << 20;
    tcp.read_buffer_size = 1 << 18;
    // Without this, programs believe the smallest packets there are is all we take (536 bytes).
    tcp.options = Some(vec![TcpOptions::MaximumSegmentSize(MTU - 40)]);
    let mut cfg = IpStackConfig::default();
    cfg.mtu(MTU)?.udp_timeout(Duration::from_secs(120)).with_tcp_config(tcp);
    let mut stack = IpStack::new(cfg, Tun(dev));
    let stop = CancellationToken::new();
    let st = stop.clone();
    let task = tokio::spawn(async move {
        let nats: Arc<Nats> = Arc::default();
        loop {
            let s = tokio::select! {
                _ = st.cancelled() => break,
                s = stack.accept() => s,
            };
            match s {
                Ok(IpStackStream::Tcp(s)) => {
                    let (core, st) = (core.clone(), st.clone());
                    tokio::spawn(async move {
                        tokio::select! { _ = st.cancelled() => {}, _ = tcp_session(core, s) => {} }
                    });
                }
                Ok(IpStackStream::Udp(s)) => {
                    let (core, st, nats) = (core.clone(), st.clone(), nats.clone());
                    tokio::spawn(async move {
                        tokio::select! { _ = st.cancelled() => {}, _ = udp_session(core, nats, s) => {} }
                    });
                }
                Ok(_) => {}
                Err(e) => {
                    log::error!("virtual adapter stopped: {e}");
                    break;
                }
            }
        }
        st.cancel();
    });
    Ok(Running { stop, task })
}

#[cfg(windows)]
fn open_device() -> Result<Arc<AsyncDevice>> {
    // Windows needs a moment to list a new adapter; until then its settings are "not found".
    fn step<T>(what: &'static str, mut f: impl FnMut() -> io::Result<T>) -> Result<T> {
        for _ in 0..20 {
            match f() {
                Err(e) if e.raw_os_error() == Some(1168) => std::thread::sleep(Duration::from_millis(150)),
                r => return r.context(what),
            }
        }
        f().context(what)
    }
    let dev = DeviceBuilder::new()
        .name(TUN_NAME)
        .description("Rawafed merged network")
        .device_guid(TUN_GUID)
        .wintun_file(crate::win::wintun_path()?.to_string_lossy().into_owned())
        .ring_capacity(0x40_0000)
        .build_async()
        .context("could not create the virtual network adapter")?;
    log::info!("virtual adapter made, driver {}", dev.version().unwrap_or_default());
    step("could not set the packet size", || dev.set_mtu(MTU))?;
    step("could not set the address", || dev.set_network_address(TUN_IP, 24, None))?;
    step("could not set the priority", || dev.set_metric(1))?;
    step("could not set DNS on the virtual adapter", || dev.set_dns_servers(&[IpAddr::V4(TUN_DNS)]))?;
    // IPv6 goes into the tunnel too, where it is refused at once, so programs use IPv4 instead of
    // slipping past the merge. Many PCs have IPv6 turned off; then there is nothing to catch.
    let v6 = dev.set_mtu_v6(MTU).and_then(|_| dev.add_address_v6(std::net::Ipv6Addr::new(0xfd72, 0x6177, 0x6166, 0, 0, 0, 0, 1), 64));
    if let Err(e) = &v6 {
        log::info!("IPv6 left alone: {e}");
    }
    crate::win::take_default_route(dev.if_index()?, v6.is_ok()).context("could not set the route")?;
    Ok(Arc::new(dev))
}

#[cfg(not(windows))]
fn open_device() -> Result<Arc<AsyncDevice>> {
    let dev = DeviceBuilder::new()
        .name(TUN_NAME)
        .ipv4(TUN_IP, 24, None)
        .mtu(MTU)
        .build_async()
        .context("could not create the virtual network adapter")?;
    for net in ["0.0.0.0/1", "128.0.0.0/1"] {
        let ok = std::process::Command::new("ip").args(["route", "add", net, "dev", TUN_NAME]).status()?.success();
        anyhow::ensure!(ok, "could not set the route");
    }
    Ok(Arc::new(dev))
}

/// The virtual adapter as the IP stack sees it, with packets it has no use for taken out.
struct Tun(Arc<AsyncDevice>);

impl AsyncRead for Tun {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        loop {
            let n = match self.0.poll_recv(cx, buf.initialize_unfilled()) {
                Poll::Ready(Ok(n)) => n,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            };
            let p = &buf.initialized()[buf.filled().len()..][..n];
            if p.is_empty() {
                continue;
            }
            match p[0] >> 4 {
                4 if n >= 20 && wanted(p) => {
                    buf.advance(n);
                    return Poll::Ready(Ok(()));
                }
                6 => {
                    if let Some(r) = refuse_v6(p) {
                        let _ = self.0.try_send(&r);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Unicast TCP or UDP. Broadcast and multicast belong to the local network, not to the internet.
fn wanted(p: &[u8]) -> bool {
    let d = Ipv4Addr::new(p[16], p[17], p[18], p[19]);
    matches!(p[9], 6 | 17) && !d.is_multicast() && !d.is_broadcast() && !d.is_unspecified() && d != Ipv4Addr::new(198, 18, 77, 255)
}

/// Internet checksum of an IPv6 packet's payload, with the addresses it covers.
fn sum_v6(p: &[u8], kind: u8) -> [u8; 2] {
    let mut sum = (p.len() - 40) as u32 + kind as u32;
    for w in p[8..].chunks(2) {
        sum += u16::from_be_bytes([w[0], *w.get(1).unwrap_or(&0)]) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    (!(sum as u16)).to_be_bytes()
}

/// Tells the sender of an IPv6 datagram that nobody listens there.
fn refuse_v6_udp(p: &[u8]) -> Option<Vec<u8>> {
    if p.len() < 48 || p[24] == 0xFF || p[8..24] == [0; 16] {
        return None;
    }
    let quote = &p[..p.len().min(1232)];
    let mut r = vec![0u8; 48];
    r.extend_from_slice(quote);
    let len = (r.len() - 40) as u16;
    r[0] = 0x60;
    r[4..6].copy_from_slice(&len.to_be_bytes());
    r[6] = 58;
    r[7] = 64;
    r[8..24].copy_from_slice(&p[24..40]);
    r[24..40].copy_from_slice(&p[8..24]);
    (r[40], r[41]) = (1, 4); // destination unreachable, port unreachable
    let sum = sum_v6(&r, 58);
    r[42..44].copy_from_slice(&sum);
    Some(r)
}

/// Answers an IPv6 connection attempt with a reset, so the program falls back to IPv4 at once.
fn refuse_v6(p: &[u8]) -> Option<Vec<u8>> {
    if p.get(6) == Some(&17) {
        return refuse_v6_udp(p);
    }
    if p.len() < 60 || p[6] != 6 || p[53] & 0x04 != 0 {
        return None;
    }
    let (seq, flags) = (u32::from_be_bytes(p[44..48].try_into().ok()?), p[53]);
    let data = (p.len() - 40).saturating_sub((p[52] >> 4) as usize * 4);
    let mut r = vec![0u8; 60];
    r[0] = 0x60;
    r[5] = 20;
    r[6] = 6;
    r[7] = 64;
    r[8..24].copy_from_slice(&p[24..40]);
    r[24..40].copy_from_slice(&p[8..24]);
    r[40..42].copy_from_slice(&p[42..44]);
    r[42..44].copy_from_slice(&p[40..42]);
    if flags & 0x10 != 0 {
        r[44..48].copy_from_slice(&p[48..52]);
        r[53] = 0x04;
    } else {
        let ack = seq.wrapping_add(data as u32 + (flags >> 1 & 1) as u32 + (flags & 1) as u32);
        r[48..52].copy_from_slice(&ack.to_be_bytes());
        r[53] = 0x14;
    }
    r[52] = 0x50;
    let sum = sum_v6(&r, 6);
    r[56..58].copy_from_slice(&sum);
    Some(r)
}

impl AsyncWrite for Tun {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.0.poll_send(cx, buf)
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

async fn owner(port: u16, udp: bool) -> Arc<str> {
    tokio::task::spawn_blocking(move || proc::owner(port, udp)).await.unwrap_or_else(|_| "".into())
}

/// Opens the outgoing side. A line that is slow to answer gets company from the next one, and the
/// first to connect wins, so a hiccup on one network is not felt as a pause.
async fn dial(core: &Arc<Core>, exe: &Arc<str>, dst: SocketAddr) -> Option<(Arc<Conn>, TcpStream)> {
    let mut tried: Vec<String> = vec![];
    let mut calls = tokio::task::JoinSet::new();
    let mut patience = Duration::MAX;
    let mut more = true;
    loop {
        if std::mem::take(&mut more) {
            if let Some(c) = core.open(exe, dst, false, &tried) {
                tried.push(c.line.ad.id.clone());
                patience = c.patience;
                calls.spawn(async move { (net::tcp(&c.line, dst, Duration::from_secs(10)).await, c) });
            } else {
                patience = Duration::MAX;
            }
        }
        tokio::select! {
            r = calls.join_next() => match r {
                Some(Ok((Ok(s), c))) => return Some((c, s)),
                Some(Ok((Err(e), c))) => {
                    log::debug!("{exe} {dst} on {}: {e}", c.line.ad.name);
                    more = true;
                }
                Some(Err(_)) => more = true,
                None => return None,
            },
            _ = tokio::time::sleep(patience.min(Duration::from_secs(60))) => more = patience < Duration::from_secs(60),
        }
    }
}

async fn tcp_session(core: Arc<Core>, app: IpStackTcpStream) {
    let mut dst = app.peer_addr();
    if dst.ip() == IpAddr::V4(TUN_DNS) {
        dst.set_ip(dns::PUBLIC[0].into());
    }
    let exe = owner(app.local_addr().port(), false).await;
    let Some((conn, remote)) = dial(&core, &exe, dst).await else { return };
    let gone = conn.line.gone.clone();
    tokio::select! {
        _ = gone.cancelled() => {}
        _ = conn.moved.cancelled() => {}
        _ = relay(app, remote, &conn) => {}
    }
}

async fn relay(app: IpStackTcpStream, mut remote: TcpStream, conn: &Conn) {
    let (mut ar, mut aw) = tokio::io::split(app);
    let (mut rr, mut rw) = remote.split();
    let up = async {
        let mut b = vec![0u8; 32 * 1024];
        while let Ok(n @ 1..) = ar.read(&mut b).await {
            if rw.write_all(&b[..n]).await.is_err() {
                break;
            }
            conn.add_tx(n);
        }
        let _ = rw.shutdown().await;
    };
    let down = async {
        let mut b = vec![0u8; 64 * 1024];
        while let Ok(n @ 1..) = rr.read(&mut b).await {
            conn.add_rx(n);
            if aw.write_all(&b[..n]).await.is_err() {
                break;
            }
        }
        let _ = aw.shutdown().await;
    };
    tokio::pin!(up, down);
    // Once one side is finished the other gets time to finish too, but not for ever.
    tokio::select! {
        _ = &mut up => { let _ = tokio::time::timeout(Duration::from_secs(600), down).await; }
        _ = &mut down => { let _ = tokio::time::timeout(Duration::from_secs(30), up).await; }
    }
}

/// One local UDP port keeps one outside port, whoever it talks to. Games and calls rely on that.
struct Nat {
    sock: UdpSocket,
    conn: Arc<Conn>,
    routes: Mutex<HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>>,
}
#[derive(Default)]
struct Nats(Mutex<HashMap<SocketAddr, Weak<Nat>>>);

impl Nats {
    fn get(&self, core: &Arc<Core>, src: SocketAddr, dst: SocketAddr, exe: &Arc<str>) -> Option<Arc<Nat>> {
        let mut m = self.0.lock().unwrap();
        if let Some(n) = m.get(&src).and_then(|w| w.upgrade()).filter(|n| !n.conn.line.gone.is_cancelled() && !n.conn.moved.is_cancelled())
        {
            return Some(n);
        }
        let conn = core.open(exe, dst, true, &[])?;
        let sock = net::udp(&conn.line).ok()?;
        let nat = Arc::new(Nat { sock, conn, routes: Mutex::default() });
        m.retain(|_, w| w.strong_count() > 0);
        m.insert(src, Arc::downgrade(&nat));
        let weak = Arc::downgrade(&nat);
        tokio::spawn(async move {
            let mut b = vec![0u8; 65536];
            loop {
                let Some(n) = weak.upgrade() else { return };
                // Wake up now and then so a forgotten port is closed.
                let got = tokio::select! {
                    _ = n.conn.moved.cancelled() => return,
                    _ = n.conn.line.gone.cancelled() => return,
                    r = tokio::time::timeout(Duration::from_secs(5), n.sock.recv_from(&mut b)) => r,
                };
                match got {
                    Ok(Ok((len, from))) => {
                        n.conn.add_rx(len);
                        let to = n.routes.lock().unwrap().get(&from).cloned();
                        if let Some(t) = to {
                            let _ = t.try_send(b[..len].to_vec());
                        }
                    }
                    // Windows reports a refused earlier packet here. The socket itself is fine.
                    Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(50)).await,
                    Err(_) => {}
                }
            }
        });
        Some(nat)
    }
}

async fn udp_session(core: Arc<Core>, nats: Arc<Nats>, mut app: IpStackUdpStream) {
    let (src, dst) = (app.local_addr(), app.peer_addr());
    let mut b = vec![0u8; 65536];
    if dst.port() == 53 {
        let server = match dst.ip() {
            IpAddr::V4(i) if i != TUN_DNS => Some(i),
            _ => None,
        };
        while let Ok(Ok(n @ 1..)) = tokio::time::timeout(Duration::from_secs(10), app.read(&mut b)).await {
            let Some(a) = dns::ask(&core, &b[..n], server).await else { return };
            if app.write_all(&a).await.is_err() {
                return;
            }
        }
        return;
    }
    let exe = owner(src.port(), true).await;
    let Some(nat) = nats.get(&core, src, dst, &exe) else { return };
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(512);
    nat.routes.lock().unwrap().insert(dst, tx);
    let gone = nat.conn.line.gone.clone();
    loop {
        tokio::select! {
            _ = gone.cancelled() => break,
            _ = nat.conn.moved.cancelled() => break,
            r = app.read(&mut b) => match r {
                Ok(n @ 1..) => {
                    let _ = nat.sock.send_to(&b[..n], dst).await;
                    nat.conn.add_tx(n);
                }
                _ => break,
            },
            p = rx.recv() => match p {
                Some(p) => if app.write_all(&p).await.is_err() { break },
                None => break,
            },
        }
    }
    nat.routes.lock().unwrap().remove(&dst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_syn_is_reset() {
        let mut p = vec![0u8; 60];
        p[0] = 0x60;
        p[5] = 20;
        p[6] = 6;
        p[8..24].copy_from_slice(&[1; 16]);
        p[24..40].copy_from_slice(&[2; 16]);
        p[40..44].copy_from_slice(&[0x10, 0, 0, 80]);
        p[44..48].copy_from_slice(&99u32.to_be_bytes());
        p[52] = 0x50;
        p[53] = 2;
        let r = refuse_v6(&p).unwrap();
        assert_eq!(r[8..24], [2; 16]);
        assert_eq!(r[40..44], [0, 80, 0x10, 0]);
        assert_eq!(r[48..52], 100u32.to_be_bytes());
        assert_eq!(r[53], 0x14);
        let mut sum: u32 = 26;
        for w in r[8..].chunks(2) {
            sum += u16::from_be_bytes([w[0], w[1]]) as u32;
        }
        assert_eq!((sum & 0xFFFF) + (sum >> 16), 0xFFFF);
        assert!(refuse_v6(&r).is_none()); // never answers a reset with a reset
        assert!(refuse_v6(&p[..50]).is_none());
    }

    #[test]
    fn ipv6_udp_is_refused() {
        let mut p = vec![0u8; 51]; // three bytes of data, an odd length
        p[0] = 0x60;
        p[5] = 11;
        p[6] = 17;
        p[8..24].copy_from_slice(&[1; 16]);
        p[24..40].copy_from_slice(&[2; 16]);
        p[48..].copy_from_slice(b"abc");
        let r = refuse_v6(&p).unwrap();
        assert_eq!((r[6], r[40], r[41]), (58, 1, 4));
        assert_eq!((&r[8..24], &r[24..40]), (&[2u8; 16][..], &[1u8; 16][..]));
        assert_eq!(r[48..], p[..]);
        assert_eq!(sum_v6(&r, 58), [0, 0]); // a right checksum sums to nothing
        p[24] = 0xFF; // multicast gets no answer
        assert!(refuse_v6(&p).is_none());
        assert!(refuse_v6(&p[..44]).is_none());
        assert!(refuse_v6(&[]).is_none());
    }
}
