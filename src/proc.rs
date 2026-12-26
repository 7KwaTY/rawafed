// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Which program owns a connection? Asked by its local port.
use std::sync::Arc;

/// Lower-case file name of the program, such as "steam.exe". Empty when unknown.
#[cfg(windows)]
pub fn owner(port: u16, udp: bool) -> Arc<str> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER},
        NetworkManagement::IpHelper::*,
        Networking::WinSock::AF_INET,
        System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    let pid = unsafe {
        let mut size = 64 * 1024u32;
        let mut buf: Vec<u32>;
        loop {
            buf = vec![0; size as usize / 4 + 1];
            let p = buf.as_mut_ptr() as *mut core::ffi::c_void;
            let r = if udp {
                GetExtendedUdpTable(p, &mut size, 0, AF_INET as u32, UDP_TABLE_OWNER_PID, 0)
            } else {
                GetExtendedTcpTable(p, &mut size, 0, AF_INET as u32, TCP_TABLE_OWNER_PID_ALL, 0)
            };
            match r {
                0 => break,
                ERROR_INSUFFICIENT_BUFFER => size += 16 * 1024,
                _ => return "".into(),
            }
        }
        let n = buf[0] as usize;
        let want = port.to_be() as u32;
        if udp {
            let t = buf.as_ptr().add(1) as *const MIB_UDPROW_OWNER_PID;
            std::slice::from_raw_parts(t, n).iter().find(|r| r.dwLocalPort & 0xFFFF == want).map(|r| r.dwOwningPid)
        } else {
            let t = buf.as_ptr().add(1) as *const MIB_TCPROW_OWNER_PID;
            let rows = std::slice::from_raw_parts(t, n);
            // Our tunnel's own address first: another program may use the same port on another adapter.
            let tun = u32::from_ne_bytes(crate::engine::TUN_IP.octets());
            rows.iter()
                .find(|r| r.dwLocalPort & 0xFFFF == want && r.dwLocalAddr == tun)
                .or_else(|| rows.iter().find(|r| r.dwLocalPort & 0xFFFF == want))
                .map(|r| r.dwOwningPid)
        }
    };
    let Some(pid) = pid else { return "".into() };
    if pid == 4 {
        return "system".into();
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return "".into();
        }
        let mut name = [0u16; 1024];
        let mut n = name.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, name.as_mut_ptr(), &mut n);
        CloseHandle(h);
        if ok == 0 {
            return "".into();
        }
        let full = String::from_utf16_lossy(&name[..n as usize]);
        full.rsplit('\\').next().unwrap_or("").to_lowercase().into()
    }
}

#[cfg(not(windows))]
pub fn owner(_: u16, _: bool) -> Arc<str> {
    std::env::var("RAWAFED_TEST_EXE").unwrap_or_default().into()
}
