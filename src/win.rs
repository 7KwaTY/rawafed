// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Windows only: routes, the tray icon, the window, and starting programs without admin rights.
use anyhow::{bail, Context, Result};
use std::{
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicIsize, Ordering::Relaxed},
        OnceLock,
    },
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::{
    Foundation::*,
    Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName},
    NetworkManagement::IpHelper::*,
    Networking::WinSock::{AF_INET, AF_INET6},
    Security::{
        Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        DuplicateTokenEx, GetTokenInformation, ImpersonateLoggedOnUser, RevertToSelf, SecurityImpersonation, TokenElevation, TokenPrimary,
        TokenUser, SECURITY_ATTRIBUTES, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_IMPERSONATE, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{CreateDirectoryW, SYNCHRONIZE},
    System::{LibraryLoader::GetModuleHandleW, Threading::*},
    UI::{Shell::*, WindowsAndMessaging::*},
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The language Windows itself is in, such as "tr-TR".
pub fn language() -> String {
    let mut b = [0u16; 85];
    let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, b.as_mut_ptr(), b.len() as i32, 0) };
    String::from_utf16_lossy(&b[..(n - 1).max(0) as usize])
}
/// A text in the language of the window.
pub fn say(key: &str) -> String {
    crate::lang::text(crate::lang::current(crate::config::load().lang.as_deref()), key)
}

/// Sends all IPv4 (and IPv6, to be refused) into the virtual adapter. Two half-routes win over any
/// default route without touching it. The full default route through a gateway of its own makes
/// Windows treat this as the PC's main internet network and show it as one. All of them go away
/// together with the adapter.
pub fn take_default_route(index: u32, v6: bool) -> Result<()> {
    let add = |family: u16, high: bool, bits: u8| unsafe {
        let mut r: MIB_IPFORWARD_ROW2 = std::mem::zeroed();
        InitializeIpForwardEntry(&mut r);
        r.InterfaceIndex = index;
        r.DestinationPrefix.PrefixLength = bits;
        r.DestinationPrefix.Prefix.si_family = family;
        r.NextHop.si_family = family;
        if family == AF_INET {
            r.DestinationPrefix.Prefix.Ipv4.sin_addr.S_un.S_addr = if high { 128 } else { 0 };
            if bits == 0 {
                r.NextHop.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(crate::engine::TUN_DNS.octets());
            }
        } else if high {
            r.DestinationPrefix.Prefix.Ipv6.sin6_addr.u.Byte[0] = 0x80;
        }
        r.Metric = 0;
        r.Protocol = 3; // set by a program
        CreateIpForwardEntry2(&r)
    };
    for high in [false, true] {
        let e = add(AF_INET, high, 1);
        if e != 0 && e != ERROR_OBJECT_ALREADY_EXISTS {
            bail!("Windows error {e}");
        }
        if v6 {
            let e = add(AF_INET6, high, 1);
            if e != 0 {
                log::info!("no IPv6 route: {e}");
            }
        }
    }
    let e = add(AF_INET, false, 0);
    if e != 0 && e != ERROR_OBJECT_ALREADY_EXISTS {
        log::warn!("Windows may not show the merged network: error {e}");
    }
    Ok(())
}

/// How Windows lists the merged network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub name: String,
    pub internet: bool,
}

/// Finds the merged network in Windows' own list and gives it our name there: left alone it is
/// "Network 7" or "Unidentified network".
pub fn shown_in_windows() -> windows::core::Result<Option<Shown>> {
    use windows::{
        core::{BSTR, GUID},
        Win32::{Networking::NetworkListManager::*, System::Com::*},
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let list: INetworkListManager = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)?;
        let all = list.GetNetworkConnections()?;
        loop {
            let (mut one, mut n) = ([None], 0);
            all.Next(&mut one, Some(&mut n))?;
            let Some(c) = one[0].take().filter(|_| n == 1) else { return Ok(None) };
            if c.GetAdapterId()? != GUID::from_u128(crate::engine::TUN_GUID) {
                continue;
            }
            let net = c.GetNetwork()?;
            let mut name = net.GetName()?.to_string();
            if name != crate::engine::TUN_NAME {
                match net.SetName(&BSTR::from(crate::engine::TUN_NAME)) {
                    Ok(()) => name = net.GetName()?.to_string(),
                    Err(e) => log::warn!("Windows calls the merged network {name:?} and keeps that: {e}"),
                }
            }
            return Ok(Some(Shown { name, internet: c.IsConnectedToInternet()?.as_bool() }));
        }
    }
}

/// Asks Windows where a folder is: people move Downloads to other disks.
fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    folder_of(id, null_mut())
}
fn folder_of(id: &windows_sys::core::GUID, whose: HANDLE) -> Option<PathBuf> {
    unsafe {
        let mut p = null_mut();
        let ok = SHGetKnownFolderPath(id, 0, whose, &mut p) == 0;
        let path = ok.then(|| {
            let n = (0..).take_while(|i| *p.add(*i) != 0).count();
            PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)))
        });
        windows_sys::Win32::System::Com::CoTaskMemFree(p as _);
        path
    }
}

pub fn local_data() -> Option<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
}

pub fn downloads() -> Option<PathBuf> {
    // Of the person at the desktop: the administrator who approved the program may be someone else.
    match desktop_token(TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_DUPLICATE) {
        Ok(t) => {
            let d = folder_of(&FOLDERID_Downloads, t);
            unsafe { CloseHandle(t) };
            d
        }
        Err(_) => known_folder(&FOLDERID_Downloads),
    }
}

/// The signed Wintun driver library, kept in Program Files: this process runs as administrator, so
/// it must not load a library from a folder that any program can write to.
pub fn wintun_path() -> Result<PathBuf> {
    library("wintun.dll", include_bytes!("../assets/wintun.dll"))
}
/// The small library through which the window finds WebView2.
pub fn webview_loader() -> Result<PathBuf> {
    library("WebView2Loader.dll", include_bytes!("../assets/WebView2Loader.dll"))
}
fn library(name: &str, dll: &[u8]) -> Result<PathBuf> {
    let dir = home()?;
    let p = dir.join(name);
    if std::fs::read(&p).ok().as_deref() != Some(dll) {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&p, dll).with_context(|| format!("could not write {name}"))?;
    }
    Ok(p)
}

/// Runs one of Windows' own tools without a console window flashing up.
fn tool(name: &str, args: &[&str]) -> Option<(bool, String)> {
    use std::os::windows::process::CommandExt;
    let dir = known_folder(&FOLDERID_System)?;
    let o = std::process::Command::new(dir.join(name)).args(args).creation_flags(CREATE_NO_WINDOW).output().ok()?;
    Some((o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned()))
}

/// How much Windows lets one connection receive per round trip. "disabled" holds every connection
/// to 64 KB, however quick the line is. No program can get around that for its own sockets.
pub fn window_level() -> Option<String> {
    crate::config::window_level(&tool("netsh.exe", &["int", "tcp", "show", "global"])?.1)
}
pub fn set_window_level(level: &str) -> bool {
    let ok = tool("netsh.exe", &["int", "tcp", "set", "global", &format!("autotuninglevel={level}")]).is_some_and(|r| r.0);
    log::info!("receive window set to {level}: {ok}");
    ok
}

const TASK: &str = "Rawafed";

pub fn starts_with_windows() -> bool {
    tool("schtasks.exe", &["/Query", "/TN", TASK]).is_some_and(|r| r.0)
}

/// A task at sign-in, because an ordinary start-up entry would ask for administrator rights every
/// time. It runs with those rights, so the program it points to must sit where only an
/// administrator can replace it: a copy in Program Files, not the file the user happened to open.
pub fn set_start_with_windows(on: bool) -> Result<()> {
    if !on {
        tool("schtasks.exe", &["/Delete", "/F", "/TN", TASK]);
        anyhow::ensure!(!starts_with_windows(), "Windows kept the start-up task");
        return Ok(());
    }
    let exe = install_copy()?;
    let user = format!("{}\\{}", std::env::var("USERDOMAIN")?, std::env::var("USERNAME")?);
    let xml = crate::config::task_xml(&user, &exe.to_string_lossy());
    let file = exe.with_file_name("start.xml");
    let utf16: Vec<u8> = [0xFEFFu16].into_iter().chain(xml.encode_utf16()).flat_map(|c| c.to_le_bytes()).collect();
    std::fs::write(&file, utf16)?;
    let done = tool("schtasks.exe", &["/Create", "/F", "/TN", TASK, "/XML", &file.to_string_lossy()]);
    let _ = std::fs::remove_file(&file);
    anyhow::ensure!(done.is_some_and(|r| r.0), "Windows refused the start-up task");
    Ok(())
}

static MYSELF: OnceLock<Option<std::fs::File>> = OnceLock::new();

/// Keeps the program's own file open so that nothing can change, rename or replace it while it runs.
/// The start-up copy is made from this very file. Made from "whatever has that name now", it would
/// let any program swap the file and be started as administrator without a question.
pub fn hold_exe() {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARE_READ: u32 = 1;
    let f = std::env::current_exe().and_then(|p| std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ).open(p));
    let _ = MYSELF.set(f.inspect_err(|e| log::warn!("could not hold the program file: {e}")).ok());
}

pub fn home() -> Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFiles).context("no Program Files folder")?.join("Rawafed"))
}

/// Puts this version into Program Files (or leaves it, when that is the one running).
pub fn install_copy() -> Result<PathBuf> {
    use std::os::windows::fs::FileExt;
    let to = home()?.join("Rawafed.exe");
    if std::env::current_exe()? == to {
        return Ok(to);
    }
    let f = MYSELF.get().and_then(|f| f.as_ref()).context("the program file could not be locked")?;
    let mut all = vec![0u8; f.metadata()?.len() as usize];
    let mut at = 0;
    while at < all.len() {
        match f.seek_read(&mut all[at..], at as u64)? {
            0 => bail!("the program file is cut short"),
            n => at += n,
        }
    }
    if std::fs::read(&to).ok().as_deref() != Some(&all) {
        std::fs::create_dir_all(home()?)?;
        std::fs::write(&to, &all).context("could not copy the program to Program Files")?;
    }
    Ok(to)
}

/// Settings, the log and the window's key. This program runs as administrator, so it must not write
/// where other programs can plant a link to somewhere else. Only administrators write here; the
/// signed-in user can read.
pub fn data_dir() -> Result<PathBuf> {
    static DIR: OnceLock<std::result::Result<PathBuf, String>> = OnceLock::new();
    let make = || -> Result<PathBuf> {
        let dir = home()?.join("data");
        std::fs::create_dir_all(home()?)?;
        let rights = wide(&format!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;{})", my_sid()?));
        unsafe {
            let mut sd = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(rights.as_ptr(), SDDL_REVISION_1, &mut sd, null_mut()) == 0 {
                bail!("Windows error {}", GetLastError());
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let ok = CreateDirectoryW(wide(&dir.to_string_lossy()).as_ptr(), &sa) != 0;
            let e = GetLastError();
            LocalFree(sd);
            if !ok && e != ERROR_ALREADY_EXISTS {
                bail!("Windows error {e}");
            }
        }
        Ok(dir)
    };
    DIR.get_or_init(|| make().map_err(|e| format!("no folder for settings: {e:#}"))).clone().map_err(anyhow::Error::msg)
}

fn my_sid() -> Result<String> {
    unsafe {
        let mut t = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 {
            bail!("Windows error {}", GetLastError());
        }
        let mut b = [0u64; 32];
        let mut n = 0;
        let ok = GetTokenInformation(t, TokenUser, b.as_mut_ptr() as _, std::mem::size_of_val(&b) as u32, &mut n);
        CloseHandle(t);
        let mut p = null_mut();
        if ok == 0 || ConvertSidToStringSidW((*(b.as_ptr() as *const TOKEN_USER)).User.Sid, &mut p) == 0 {
            bail!("Windows error {}", GetLastError());
        }
        let n = (0..).take_while(|i| *p.add(*i) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
        LocalFree(p as _);
        Ok(s)
    }
}

/// Up to 0.3 the settings were in the user's own folder. Takes them over and clears that folder.
pub fn move_old_settings() {
    let Some(old) = std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Rawafed")) else { return };
    let new = crate::config::dir();
    for f in ["config.json", "downloads.json"] {
        if new.join(f).exists() || std::fs::metadata(old.join(f)).map_or(true, |m| m.len() > 4 << 20) {
            continue;
        }
        let Ok(b) = std::fs::read(old.join(f)) else { continue };
        if serde_json::from_slice::<serde_json::Value>(&b).is_ok() && std::fs::write(new.join(f), b).is_ok() {
            log::info!("took over {f}");
        }
    }
    let _ = as_user(|| {
        for f in ["config.json", "config.json.tmp", "downloads.json", "downloads.tmp", "window.txt", "log.txt", "log.old.txt"] {
            let _ = std::fs::remove_file(old.join(f));
        }
        std::fs::remove_dir(&old)
    });
}

/// A token of the desktop, which runs with the ordinary rights of the signed-in user.
fn desktop_token(access: u32) -> std::io::Result<HANDLE> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        if pid == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "the desktop is not ready"));
        }
        let ph = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if ph.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut t = null_mut();
        let r = if OpenProcessToken(ph, access, &mut t) != 0 { Ok(t) } else { Err(std::io::Error::last_os_error()) };
        CloseHandle(ph);
        r
    }
}

pub fn desktop_ready() -> bool {
    desktop_token(TOKEN_QUERY).map(|t| unsafe { CloseHandle(t) }).is_ok()
}

/// Does something with files as the signed-in user, not as administrator. Downloads go to folders
/// that anyone can rearrange, so this program's own rights must never apply to them.
pub fn as_user<T>(f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            if unsafe { RevertToSelf() } == 0 {
                std::process::abort(); // never go on with the wrong rights
            }
        }
    }
    let t = desktop_token(TOKEN_QUERY | TOKEN_DUPLICATE)?;
    let ok = unsafe { ImpersonateLoggedOnUser(t) } != 0;
    let e = std::io::Error::last_os_error();
    unsafe { CloseHandle(t) };
    if !ok {
        return Err(e);
    }
    let _back = Back;
    f()
}

/// Asks for a folder with Windows' own dialog. None when the user changes their mind.
pub fn pick_folder(now: &Path) -> Result<Option<PathBuf>> {
    use windows::{
        core::HSTRING,
        Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            System::Com::*,
            UI::Shell::{
                FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
                SIGDN_FILESYSPATH,
            },
        },
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        // An owner that is always on top keeps the dialog from opening behind the window.
        let class = wide("STATIC");
        let owner = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        SetForegroundWindow(owner);
        let ask = || -> windows::core::Result<Option<PathBuf>> {
            let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            d.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(now.as_os_str()), None) {
                let _ = d.SetFolder(&i);
            }
            match d.Show(Some(HWND(owner))) {
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                r => r?,
            }
            let p = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            Ok(Some(s.into()))
        };
        let r = ask();
        DestroyWindow(owner);
        CoUninitialize();
        Ok(r?)
    }
}

/// Takes back everything the program has put on the PC. The last step runs after this program has
/// ended, because a running program can't delete itself.
pub fn remove_all(window_before: Option<&str>) {
    use std::os::windows::process::CommandExt;
    if let Some(l) = window_before {
        set_window_level(l);
    }
    if let Err(e) = set_start_with_windows(false) {
        log::warn!("{e:#}");
    }
    let (Some(sys), Ok(dir)) = (known_folder(&FOLDERID_System), home()) else { return };
    if let Some(p) = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Rawafed")) {
        // The window's own files stay in use until the person closes it, so this one waits for that.
        let (cmd, p) = (sys.join("cmd.exe"), p.display());
        start_as_user(
            &format!(
                r#""{}" /d /c for /l %i in (1,1,900) do @(if not exist "{p}" exit) & rmdir /s /q "{p}" 2>nul & ping -n 3 127.0.0.1 >nul"#,
                cmd.display()
            ),
            true,
        );
    }
    // Started by Windows, the window runs from this folder and holds it until it is closed.
    let line = format!(
        r#"/d /c for /l %i in (1,1,900) do @(if not exist "{0}" exit) & rmdir /s /q "{0}" 2>nul & ping -n 3 127.0.0.1 >nul"#,
        dir.display()
    );
    let r = std::process::Command::new(sys.join("cmd.exe")).raw_arg(line).current_dir(&sys).creation_flags(CREATE_NO_WINDOW).spawn();
    if let Err(e) = r {
        log::warn!("could not remove {}: {e}", dir.display());
    }
}

const ONE: &str = r"Global\Rawafed-one-copy";
pub fn already_running() -> Option<AtWork> {
    if taken(ONE) {
        Some(left_behind().unwrap_or(AtWork { url: String::new(), same_version: true }))
    } else {
        None
    }
}
/// Another version was opened by hand: the one at work ends, as with its own button, and makes room.
pub fn take_over(url: &str) -> bool {
    use std::io::{Read, Write};
    let Some((host, key)) = url.trim_start_matches("http://").split_once("/#") else { return false };
    if !crate::window::ours(url) {
        return false;
    }
    let ask = || -> std::io::Result<()> {
        let mut s = std::net::TcpStream::connect(host)?;
        s.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
        write!(s, "POST /api/quit HTTP/1.1\r\nHost: {host}\r\nx-key: {key}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
        s.read_to_end(&mut vec![]).map(|_| ())
    };
    let _ = ask();
    let Ok(f) = home().map(|h| h.join("data").join("window.txt")) else { return false };
    for _ in 0..100 {
        if !f.exists() {
            std::thread::sleep(std::time::Duration::from_millis(2500)); // it closes its files a moment later
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    false
}
/// Up to 0.3 the program used another mark. Two copies would fight over one adapter.
pub fn old_version_running() -> bool {
    taken(r"Local\Rawafed-one-copy")
}
/// Leaves a mark that lasts until the program ends. True when it was there already.
fn taken(name: &str) -> bool {
    unsafe {
        CreateMutexW(null(), 0, wide(name).as_ptr());
        GetLastError() == ERROR_ALREADY_EXISTS
    }
}

pub fn message(text: &str) {
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide("Rawafed").as_ptr(), MB_ICONERROR | MB_SETFOREGROUND) };
}

/// Starts a program as the signed-in user, not as administrator, by borrowing the desktop's token.
fn start_as_user(cmd: &str, hidden: bool) -> bool {
    let Ok(tok) = desktop_token(TOKEN_DUPLICATE) else { return false };
    unsafe {
        let mut user = null_mut();
        let mut ok = DuplicateTokenEx(tok, TOKEN_ALL_ACCESS, null(), SecurityImpersonation, TokenPrimary, &mut user) != 0;
        CloseHandle(tok);
        if ok {
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let mut c = wide(cmd);
            ok = CreateProcessWithTokenW(
                user,
                0,
                null(),
                c.as_mut_ptr(),
                if hidden { CREATE_NO_WINDOW } else { 0 },
                null(),
                null(),
                &si,
                &mut pi,
            ) != 0;
            if ok {
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
            } else {
                log::warn!("could not start as user: {}", GetLastError());
            }
            CloseHandle(user);
        }
        ok
    }
}

/// Opens the window as a copy of this program with the ordinary rights of the signed-in user, never
/// as administrator: what shows web pages must not have such rights.
pub fn open_window(url: &str) {
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    if !crate::window::ours(url) || crate::window::bring_up(url) {
        return;
    }
    if let Err(e) = webview_loader() {
        log::warn!("{e:#}");
    }
    let done = std::env::current_exe().is_ok_and(|e| start_as_user(&format!("\"{}\" --window {url}", e.display()), false));
    if !done && !start_as_user(&format!("explorer.exe \"{url}\""), false) {
        log::warn!("could not open the window");
    }
}

pub fn elevated() -> bool {
    unsafe {
        let (mut t, mut e, mut n) = (null_mut(), TOKEN_ELEVATION { TokenIsElevated: 0 }, 0);
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 {
            return false;
        }
        GetTokenInformation(t, TokenElevation, &mut e as *mut _ as _, std::mem::size_of_val(&e) as u32, &mut n);
        CloseHandle(t);
        e.TokenIsElevated != 0
    }
}

/// Starts this program again after asking for administrator rights, which the network adapter needs.
pub fn ask_for_rights() {
    let Ok(exe) = std::env::current_exe() else { return };
    let args: Vec<String> = std::env::args().skip(1).filter(|a| a == "--quiet").chain(["--asked".into()]).collect();
    let (verb, exe, args) = (wide("runas"), wide(&exe.to_string_lossy()), wide(&args.join(" ")));
    // Nothing to say when the person answers no.
    unsafe { ShellExecuteW(null_mut(), verb.as_ptr(), exe.as_ptr(), args.as_ptr(), null(), SW_SHOWNORMAL) };
}

/// What a working copy leaves for the ones after it: the address of its page and its version.
pub struct AtWork {
    pub url: String,
    pub same_version: bool,
}
fn left_behind() -> Option<AtWork> {
    let t = std::fs::read_to_string(home().ok()?.join("data").join("window.txt")).ok()?;
    let mut l = t.lines();
    Some(AtWork { url: l.next()?.trim().into(), same_version: l.next() == Some(env!("CARGO_PKG_VERSION")) })
}
/// Is a copy already at work? Needs no rights.
pub fn at_work() -> Option<AtWork> {
    let m = unsafe { OpenMutexW(SYNCHRONIZE, 0, wide(ONE).as_ptr()) };
    if m.is_null() && unsafe { GetLastError() } != ERROR_ACCESS_DENIED {
        return None;
    }
    if !m.is_null() {
        unsafe { CloseHandle(m) };
    }
    left_behind()
}

pub fn show_file(p: &Path) {
    start_as_user(&format!("explorer.exe /select,\"{}\"", p.display()), false);
}

pub fn show_networks() {
    let Some(dir) = known_folder(&FOLDERID_System) else { return };
    start_as_user(&format!("\"{}\" ncpa.cpl", dir.join("control.exe").display()), false);
}

static TRAY: AtomicIsize = AtomicIsize::new(0);
static HOOKS: OnceLock<(String, CancellationToken)> = OnceLock::new();
const CLICK: u32 = WM_APP + 1;

pub fn tray(url: String, quit: CancellationToken) {
    let _ = HOOKS.set((url, quit));
    std::thread::spawn(|| unsafe {
        let inst = GetModuleHandleW(null());
        let class = wide("RawafedTray");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(tray_proc);
        wc.hInstance = inst;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let w = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
        TRAY.store(w as isize, Relaxed);
        icon(w, NIM_ADD);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    });
}

pub fn tray_gone() {
    let w = TRAY.load(Relaxed) as HWND;
    if !w.is_null() {
        unsafe { icon(w, NIM_DELETE) };
    }
}

unsafe fn icon(w: HWND, what: NOTIFY_ICON_MESSAGE) {
    let mut n: NOTIFYICONDATAW = std::mem::zeroed();
    n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = w;
    n.uID = 1;
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = CLICK;
    const ICON: usize = 1; // resource number, passed as a pointer
    n.hIcon = LoadIconW(GetModuleHandleW(null()), ICON as *const u16);
    if n.hIcon.is_null() {
        n.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
    }
    for (a, b) in n.szTip.iter_mut().zip(wide(&say("name"))) {
        *a = b;
    }
    Shell_NotifyIconW(what, &n);
}

unsafe extern "system" fn tray_proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    static RESTARTED: OnceLock<u32> = OnceLock::new();
    let restarted = *RESTARTED.get_or_init(|| RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
    let hooks = HOOKS.get();
    if msg == restarted {
        icon(w, NIM_ADD); // Explorer restarted and forgot the icon
        return 0;
    }
    if msg == WM_ENDSESSION && wp != 0 {
        log::info!("Windows is shutting down");
        if let Some((_, quit)) = hooks {
            quit.cancel();
            // Windows ends the program once this returns. Give it a moment to save.
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        return 0;
    }
    if msg == CLICK {
        match lp as u32 {
            WM_LBUTTONUP => {
                if let Some((url, _)) = hooks {
                    open_window(url);
                }
            }
            WM_RBUTTONUP => {
                let m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, 1, wide(&say("open")).as_ptr());
                AppendMenuW(m, MF_STRING, 2, wide(&say("quit")).as_ptr());
                let mut p = POINT { x: 0, y: 0 };
                GetCursorPos(&mut p);
                SetForegroundWindow(w);
                let c = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, 0, w, null());
                DestroyMenu(m);
                if let Some((url, quit)) = hooks {
                    match c {
                        1 => open_window(url),
                        2 => quit.cancel(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        return 0;
    }
    DefWindowProcW(w, msg, wp, lp)
}
