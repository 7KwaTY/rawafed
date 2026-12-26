// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Finds the network adapters that lead to the internet: up, with an IPv4 address and a gateway.
use crate::core::Adapter;

const VIRTUAL: &[&str] = &[
    "wintun",
    "wireguard",
    "tap-",
    "tap ",
    "vpn",
    "virtual",
    "vmware",
    "virtualbox",
    "tailscale",
    "zerotier",
    "cloudflare",
    "warp",
    "hamachi",
    "radmin",
    "fortinet",
    "openvpn",
    "tunnel",
    "loopback",
    "speedify",
    "net-merge",
    "bluestacks",
];

pub fn looks_virtual(desc: &str) -> bool {
    let d = desc.to_lowercase();
    VIRTUAL.iter().any(|v| d.contains(v))
}

#[cfg(windows)]
pub fn list() -> Vec<Adapter> {
    use std::net::Ipv4Addr;
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Networking::WinSock::{AF_INET, SOCKADDR, SOCKADDR_IN},
    };
    unsafe fn v4(a: *const SOCKADDR) -> Option<Ipv4Addr> {
        if a.is_null() || (*a).sa_family != AF_INET {
            return None;
        }
        Some(Ipv4Addr::from(u32::from_be((*(a as *const SOCKADDR_IN)).sin_addr.S_un.S_addr)))
    }
    unsafe fn wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let n = (0..).take_while(|i| *p.add(*i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
    let mut out = vec![];
    unsafe {
        let mut size = 32 * 1024u32;
        let mut buf: Vec<u64>;
        loop {
            buf = vec![0; size as usize / 8 + 1];
            let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
            let r = GetAdaptersAddresses(AF_INET as u32, flags, std::ptr::null(), buf.as_mut_ptr() as *mut _, &mut size);
            match r {
                0 => break,
                ERROR_BUFFER_OVERFLOW => size += 8 * 1024,
                e => {
                    log::debug!("GetAdaptersAddresses: {e}");
                    return out;
                }
            }
        }
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = &*p;
            p = a.Next;
            let name = wide(a.FriendlyName);
            if a.OperStatus != IfOperStatusUp || a.IfType == 24 || name == crate::engine::TUN_NAME {
                continue;
            }
            let mut ip = None;
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() && ip.is_none() {
                ip = v4((*u).Address.lpSockaddr).filter(|i| !i.is_link_local() && !i.is_unspecified());
                u = (*u).Next;
            }
            let mut gw = None;
            let mut g = a.FirstGatewayAddress;
            while !g.is_null() && gw.is_none() {
                gw = v4((*g).Address.lpSockaddr);
                g = (*g).Next;
            }
            let (Some(ip), Some(_)) = (ip, gw) else { continue };
            let mut dns = vec![];
            let mut d = a.FirstDnsServerAddress;
            while !d.is_null() {
                dns.extend(v4((*d).Address.lpSockaddr));
                d = (*d).Next;
            }
            let desc = wide(a.Description);
            let id = std::ffi::CStr::from_ptr(a.AdapterName as *const _).to_string_lossy().into_owned();
            let low = desc.to_lowercase();
            let kind = match a.IfType {
                71 => "wifi",
                243 | 244 => "mobile",
                _ if low.contains("ndis") || low.contains("apple mobile") || low.contains("tether") => "phone",
                _ if low.contains("bluetooth") => "bluetooth",
                _ => "ethernet",
            };
            let virt = looks_virtual(&desc) || matches!(a.IfType, 131 | 53 | 23);
            out.push(Adapter { id, name, desc, kind, index: a.Anonymous1.Anonymous.IfIndex, ip, dns, virt });
        }
    }
    out
}

/// Everything the adapter has received and sent since it came up.
#[cfg(windows)]
pub fn carried(a: &Adapter) -> Option<u64> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry2, MIB_IF_ROW2};
    unsafe {
        let mut r: MIB_IF_ROW2 = std::mem::zeroed();
        r.InterfaceIndex = a.index;
        (GetIfEntry2(&mut r) == 0).then_some(r.InOctets + r.OutOctets)
    }
}
#[cfg(not(windows))]
pub fn carried(a: &Adapter) -> Option<u64> {
    let read = |n: &str| std::fs::read_to_string(format!("/sys/class/net/{}/statistics/{n}", a.id)).ok()?.trim().parse::<u64>().ok();
    Some(read("rx_bytes")? + read("tx_bytes")?)
}

/// Linux: enough for development and the automatic tests.
#[cfg(not(windows))]
pub fn list() -> Vec<Adapter> {
    let run = |args: &[&str]| -> serde_json::Value {
        std::process::Command::new("ip").args(args).output().ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default()
    };
    let routes = run(&["-j", "-4", "route", "show", "default"]);
    let addrs = run(&["-j", "-4", "addr"]);
    let mut out: Vec<Adapter> = vec![];
    for r in routes.as_array().into_iter().flatten() {
        let (Some(dev), Some(_)) = (r["dev"].as_str(), r["gateway"].as_str()) else { continue };
        if out.iter().any(|a| a.id == dev) || dev == crate::engine::TUN_NAME {
            continue;
        }
        let Some(a) = addrs.as_array().into_iter().flatten().find(|a| a["ifname"] == dev) else { continue };
        let Some(ip) = a["addr_info"][0]["local"].as_str().and_then(|s| s.parse().ok()) else { continue };
        out.push(Adapter {
            id: dev.into(),
            name: dev.into(),
            desc: dev.into(),
            kind: if dev.starts_with("wl") {
                "wifi"
            } else if dev.starts_with("usb") {
                "phone"
            } else {
                "ethernet"
            },
            index: a["ifindex"].as_u64().unwrap_or(0) as u32,
            ip,
            dns: std::env::var_os("RAWAFED_TEST_DNS").and_then(|_| r["gateway"].as_str()?.parse().ok()).into_iter().collect(),
            virt: looks_virtual(dev),
        });
    }
    out
}

#[test]
fn the_network_of_a_virtual_machine_is_a_real_one() {
    assert!(!looks_virtual("Microsoft Hyper-V Network Adapter #3"));
    // This one belongs to the PC that runs the virtual machine.
    assert!(looks_virtual("Hyper-V Virtual Ethernet Adapter"));
    assert!(looks_virtual("TAP-Windows Adapter V9"));
    assert!(!looks_virtual("Realtek Gaming 2.5GbE Family Controller"));
}
