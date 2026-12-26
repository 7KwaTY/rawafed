// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Name lookups. The name servers of the user's own networks come first: they know the names inside
//! the home or office, and they carry whatever filter the owner of the network has set. Every
//! working line is asked, so one slow or broken line never makes browsing slow, and public servers
//! step in when none of the networks' own answers.
use crate::{core::Core, net};
use anyhow::{bail, Result};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::task::JoinSet;

pub const PUBLIC: [Ipv4Addr; 2] = [Ipv4Addr::new(1, 1, 1, 1), Ipv4Addr::new(8, 8, 8, 8)];

/// Returns (record type, offset of the end of the question) of a one-question query.
fn question(q: &[u8]) -> Option<(u16, usize)> {
    if q.len() < 17 || q[2] & 0x80 != 0 || q[4..6] != [0, 1] {
        return None;
    }
    let mut i = 12;
    loop {
        let n = *q.get(i)? as usize;
        i += 1;
        if n == 0 {
            break;
        }
        if n > 63 {
            return None;
        }
        i += n;
    }
    Some((u16::from_be_bytes([*q.get(i)?, *q.get(i + 1)?]), i + 4)).filter(|(_, e)| *e <= q.len())
}

/// "This name exists but has no such record". Used for IPv6 lookups: lines are merged over IPv4.
fn empty_answer(q: &[u8], end: usize) -> Vec<u8> {
    let mut a = q[..end].to_vec();
    a[2] = 0x80 | (q[2] & 0x79);
    a[3] = 0x80;
    a[6..12].fill(0);
    a
}

/// The name asked for, in lower case.
fn name(q: &[u8]) -> String {
    let (mut i, mut out) = (12, vec![]);
    while let Some(n) = q.get(i).map(|n| *n as usize).filter(|n| (1..64).contains(n)) {
        out.push(String::from_utf8_lossy(q.get(i + 1..i + 1 + n).unwrap_or(&[])).to_ascii_lowercase());
        i += n + 1;
    }
    out.join(".")
}

/// A name that only the network itself can know: a printer, a router, a page inside an office.
fn is_local(name: &str) -> bool {
    const ENDS: &[&str] = &["local", "lan", "home", "internal", "intranet", "corp", "private", "localdomain", "home.arpa", "localhost"];
    let private = |z: &str| {
        let mut p = z.rsplit('.').map(|x| x.parse::<u8>().unwrap_or(0));
        matches!((p.next(), p.next()), (Some(10), _) | (Some(192), Some(168)) | (Some(169), Some(254)) | (Some(172), Some(16..=31)))
    };
    !name.contains('.')
        || ENDS.iter().any(|e| name.strip_suffix(e).is_some_and(|r| r.ends_with('.')))
        || name.strip_suffix(".in-addr.arpa").is_some_and(private)
}

/// Whom to ask, on which line, after how many milliseconds. `own` holds each line's name servers,
/// the line for browsing first: its filter, if it has one, decides.
fn plan(own: &[Vec<Ipv4Addr>], local: bool) -> Vec<(usize, Ipv4Addr, u64)> {
    let mut out = vec![];
    let none = own.iter().all(|o| o.is_empty());
    for (i, servers) in own.iter().enumerate() {
        for (k, s) in servers.iter().take(2).enumerate() {
            out.push((i, *s, if i == 0 { 0 } else { 200 } + k as u64 * 150));
        }
        for (k, s) in PUBLIC.iter().enumerate().filter(|_| !local) {
            out.push((i, *s, if none { 0 } else { 700 } + k as u64 * 150));
        }
    }
    out
}

/// "There is no such name".
fn unknown(a: &[u8]) -> bool {
    a[3] & 15 == 3
}

/// An answer to this very query (same id, same question) that is not a server failure.
fn matches(q: &[u8], a: &[u8], end: usize) -> bool {
    a.len() >= end && a[..2] == q[..2] && a[2] & 0x80 != 0 && a[12..end].eq_ignore_ascii_case(&q[12..end]) && !matches!(a[3] & 15, 2 | 5)
}

pub async fn ask(core: &Arc<Core>, q: &[u8], server: Option<Ipv4Addr>) -> Option<Vec<u8>> {
    let (kind, end) = question(q)?;
    if matches!(kind, 28 | 65 | 64) {
        // AAAA, and HTTPS/SVCB records, which can carry IPv6 hints.
        return Some(empty_answer(q, end));
    }
    let mut set = JoinSet::new();
    let mut add = |line: Arc<crate::core::Line>, to: Ipv4Addr, wait: u64| {
        let q = q.to_vec();
        set.spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let s = net::udp(&line).ok()?;
            let to: SocketAddr = (IpAddr::V4(to), 53).into();
            s.connect(to).await.ok()?;
            let mut buf = vec![0u8; 4096];
            for _ in 0..2 {
                s.send(&q).await.ok()?;
                let until = tokio::time::Instant::now() + Duration::from_millis(1800);
                while let Ok(r) = tokio::time::timeout_at(until, s.recv(&mut buf)).await {
                    match r {
                        Ok(n) if matches(&q, &buf[..n], end) => return Some(buf[..n].to_vec()),
                        Ok(_) => continue,
                        Err(_) => return None,
                    }
                }
            }
            None
        });
    };
    let mut lines = core.usable();
    let local = server.is_none() && is_local(&name(q));
    match server {
        // The program chose a server itself.
        Some(s) => lines.iter().for_each(|l| add(l.clone(), s, 0)),
        None => {
            if let Some(h) = core.home_line(&lines) {
                lines.sort_by_key(|l| l.ad.id != h.ad.id);
            }
            let own: Vec<_> = lines.iter().map(|l| l.ad.dns.clone()).collect();
            for (i, s, wait) in plan(&own, local) {
                add(lines[i].clone(), s, wait);
            }
        }
    }
    let mut no = None;
    while let Some(r) = set.join_next().await {
        match r {
            // One network not knowing a local name says nothing about the others.
            Ok(Some(a)) if local && unknown(&a) => no = Some(a),
            Ok(Some(a)) => {
                core.note_site(&name(q), &addresses(&a));
                return Some(a);
            }
            _ => {}
        }
    }
    no.or_else(|| {
        local.then(|| {
            let mut a = empty_answer(q, end);
            a[3] |= 3;
            a
        })
    })
}

/// Looks up the IPv4 addresses of a host.
pub async fn resolve(core: &Arc<Core>, host: &str) -> Result<Vec<Ipv4Addr>> {
    if let Ok(ip) = host.parse() {
        return Ok(vec![ip]);
    }
    type Cache = Mutex<HashMap<String, (Instant, Vec<Ipv4Addr>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((t, ips)) = cache.lock().unwrap().get(host) {
        if t.elapsed() < Duration::from_secs(60) {
            return Ok(ips.clone());
        }
    }
    let mut q = vec![0u8; 12];
    q[..2].copy_from_slice(&rand::random::<[u8; 2]>());
    q[2] = 1;
    q[5] = 1;
    for part in host.trim_end_matches('.').split('.') {
        if part.is_empty() || part.len() > 63 {
            bail!("bad host name");
        }
        q.push(part.len() as u8);
        q.extend(part.as_bytes());
    }
    q.extend([0, 0, 1, 0, 1]);
    let Some(a) = ask(core, &q, None).await else { bail!("could not look up {host}") };
    let ips = addresses(&a);
    if ips.is_empty() {
        bail!("no address for {host}");
    }
    cache.lock().unwrap().insert(host.to_string(), (Instant::now(), ips.clone()));
    Ok(ips)
}

fn addresses(a: &[u8]) -> Vec<Ipv4Addr> {
    let mut out = vec![];
    let _ = (|| -> Option<()> {
        let skip = |mut i: usize| -> Option<usize> {
            loop {
                match *a.get(i)? {
                    0 => return Some(i + 1),
                    n if n >= 0xC0 => return Some(i + 2),
                    n => i += n as usize + 1,
                }
            }
        };
        let mut i = skip(12)? + 4;
        for _ in 0..u16::from_be_bytes([a[6], a[7]]) {
            i = skip(i)?;
            let h = a.get(i..i + 10)?;
            let len = u16::from_be_bytes([h[8], h[9]]) as usize;
            let d = a.get(i + 10..i + 10 + len)?;
            if h[..2] == [0, 1] && len == 4 {
                out.push(Ipv4Addr::new(d[0], d[1], d[2], d[3]));
            }
            i += 10 + len;
        }
        Some(())
    })();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn query(kind: u8) -> Vec<u8> {
        let mut q = vec![7, 9, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        q.extend(b"\x05steam\x03com\x00\x00");
        q.extend([kind, 0, 1]);
        q
    }
    #[test]
    fn ipv6_lookup_gets_an_empty_answer() {
        let q = query(28);
        let (k, e) = question(&q).unwrap();
        assert_eq!((k, e), (28, q.len()));
        let a = empty_answer(&q, e);
        assert!(matches(&q, &a, e));
        assert!(addresses(&a).is_empty());
    }
    #[test]
    fn reads_addresses_past_an_alias() {
        let mut a = query(1);
        a[2] = 0x81;
        a[7] = 2;
        a.extend([0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 2, 0xC0, 12]);
        a.extend([0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 1, 2, 3, 4]);
        assert_eq!(addresses(&a), [Ipv4Addr::new(1, 2, 3, 4)]);
    }
    #[test]
    fn local_names_are_told_apart() {
        for n in ["printer", "nas.lan", "router.home", "tv.local", "x.home.arpa", "1.1.168.192.in-addr.arpa", "9.8.7.10.in-addr.arpa"] {
            assert!(is_local(n), "{n}");
        }
        for n in ["steam.com", "local.com", "wlan.org", "mylan.net", "8.8.8.8.in-addr.arpa", "1.0.32.172.in-addr.arpa"] {
            assert!(!is_local(n), "{n}");
        }
        assert_eq!(name(&query(1)), "steam.com");
        assert_eq!(name(&[0; 13]), "");
    }
    #[test]
    fn the_networks_own_servers_come_first() {
        let r = |n| Ipv4Addr::new(192, 168, n, 1);
        let p = plan(&[vec![r(1)], vec![r(2)]], false);
        assert_eq!(p[0], (0, r(1), 0));
        assert!(p.contains(&(1, r(2), 200)));
        assert!(p.iter().filter(|x| PUBLIC.contains(&x.1)).all(|x| x.2 >= 700));
        assert!(plan(&[vec![r(1)], vec![]], true).iter().all(|x| x.1 == r(1)));
        assert_eq!(plan(&[vec![], vec![]], false)[0], (0, PUBLIC[0], 0));
    }
    #[test]
    fn garbage_is_refused() {
        assert!(question(&[0; 5]).is_none());
        assert!(question(&[255; 40]).is_none());
        for n in 12..40 {
            addresses(&vec![0xC1; n]);
            addresses(&vec![1; n]);
        }
    }
}
