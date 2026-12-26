// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Rawafed's own window. It is a second copy of the program that runs with ordinary rights and does
//! nothing but show the page, through WebView2, which is part of Windows 11 and of most Windows 10
//! PCs. Where WebView2 is missing, a frameless browser window takes its place.
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    ffi::c_void,
    path::PathBuf,
    ptr::{null, null_mut},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::core::{Interface, HRESULT, HSTRING, PCWSTR};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE},
            Gdi::{CreateSolidBrush, DeleteObject, FillRect, InvalidateRect},
        },
        System::{
            Com::{CoInitializeEx, COINIT_APARTMENTTHREADED},
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH},
        },
        UI::{
            HiDpi::{GetDpiForSystem, GetDpiForWindow},
            Input::KeyboardAndMouse::SetFocus,
            Shell::SetCurrentProcessExplicitAppUserModelID,
            WindowsAndMessaging::*,
        },
    },
};

const CLASS: *const u16 = w!("RawafedWindow");
/// A property of the window: which run of the program it shows.
const PORT: *const u16 = w!("RawafedPort");

/// Where the window was and what colour it had, kept for the next time.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    rect: Option<[i32; 4]>,
    max: bool,
    bar: String,
    ink: String,
}
impl Default for Kept {
    fn default() -> Self {
        Self { rect: None, max: false, bar: "#141516".into(), ink: "#f3f3f4".into() }
    }
}

#[derive(Default)]
struct Win {
    kept: Kept,
    view: Option<ICoreWebView2Controller>,
    /// WebView2 could not be used.
    failed: bool,
    /// The window was closed. What WebView2 breaks off because of that is no failure.
    closed: bool,
}
thread_local!(static WIN: RefCell<Win> = RefCell::default());

/// What the page tells its window.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Told {
    bar: Option<String>,
    ink: Option<String>,
    close: bool,
}

fn folder() -> PathBuf {
    crate::win::local_data().unwrap_or_default().join("Rawafed")
}

/// Why the window is not our own. The button that copies the log takes this along.
fn note(what: &str) {
    let _ = std::fs::create_dir_all(folder());
    let _ = std::fs::write(folder().join("window.log"), what);
}

/// Our own address and nothing else: it may come from a file or a command line.
pub fn ours(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:") && url.bytes().all(|b| b.is_ascii_alphanumeric() || b":/.#".contains(&b))
}

fn port_of(url: &str) -> isize {
    url.trim_start_matches("http://127.0.0.1:").split('/').next().and_then(|p| p.parse().ok()).unwrap_or(0)
}

/// Brings up the window that already shows this address. One left over from an earlier run is closed.
pub fn bring_up(url: &str) -> bool {
    unsafe {
        let mut h = null_mut();
        loop {
            h = FindWindowExW(null_mut(), h, CLASS, null());
            if h.is_null() {
                return false;
            }
            if GetPropW(h, PORT) as isize == port_of(url) {
                ShowWindow(h, if IsIconic(h) != 0 { SW_RESTORE } else { SW_SHOW });
                SetForegroundWindow(h);
                return true;
            }
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
    }
}

/// The program has ended: its window goes, too.
pub fn close_all() {
    unsafe {
        let mut h = null_mut();
        loop {
            h = FindWindowExW(null_mut(), h, CLASS, null());
            if h.is_null() {
                return;
            }
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
    }
}

/// Shows the page until the window is closed.
pub fn run(url: &str) {
    if !ours(url) || bring_up(url) {
        return;
    }
    let kept: Kept = std::fs::read(folder().join("window.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    WIN.with_borrow_mut(|w| w.kept = kept);
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(w!("Rawafed.Window"));
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let h = make_window(url);
        let started = if h.is_null() { Err(anyhow::anyhow!("no window")) } else { start_view(h, url) };
        if let Err(e) = started {
            give_up(&format!("could not start WebView2: {e:#}"));
            if !h.is_null() {
                DestroyWindow(h);
            }
        }
        let mut m = std::mem::zeroed();
        while !WIN.with_borrow(|w| w.failed) && GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    if WIN.with_borrow(|w| w.failed) {
        in_browser(url);
    }
}

unsafe fn make_window(url: &str) -> HWND {
    let inst = GetModuleHandleW(null());
    let mut wc: WNDCLASSEXW = std::mem::zeroed();
    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    wc.lpfnWndProc = Some(proc);
    wc.hInstance = inst;
    wc.lpszClassName = CLASS;
    wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
    // The first icon of the program's own file, in both sizes.
    let icon = |c| LoadImageW(inst, 1 as _, IMAGE_ICON, GetSystemMetrics(c), GetSystemMetrics(c), 0) as HICON;
    (wc.hIcon, wc.hIconSm) = (icon(SM_CXICON), icon(SM_CXSMICON));
    RegisterClassExW(&wc);
    let k = WIN.with_borrow(|w| w.kept.clone());
    let s = |x: i32| x * GetDpiForSystem() as i32 / 96;
    let h = CreateWindowExW(
        0,
        CLASS,
        w!("Rawafed"),
        WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        s(1136),
        s(840),
        null_mut(),
        null_mut(),
        inst,
        null(),
    );
    if h.is_null() {
        return h;
    }
    SetPropW(h, PORT, port_of(url) as _);
    paint_bar(h, &k);
    let mut p: WINDOWPLACEMENT = std::mem::zeroed();
    p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    GetWindowPlacement(h, &mut p);
    if let Some([left, top, right, bottom]) = k.rect.filter(|r| r[2] - r[0] > 200 && r[3] - r[1] > 200) {
        p.rcNormalPosition = RECT { left, top, right, bottom }; // Windows moves it if that screen is gone
    }
    p.showCmd = if k.max { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL } as u32;
    SetWindowPlacement(h, &p);
    SetForegroundWindow(h);
    h
}

fn rgb(hex: &str) -> Option<[u8; 3]> {
    let n = u32::from_str_radix(hex.strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}
fn color([r, g, b]: [u8; 3]) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// The title bar takes the colour of the design (Windows 11), or at least its brightness (Windows 10).
unsafe fn paint_bar(h: HWND, k: &Kept) {
    let (Some(bar), Some(ink)) = (rgb(&k.bar), rgb(&k.ink)) else { return };
    let dark = (bar.iter().map(|c| *c as u32).sum::<u32>() < 384) as i32;
    let set = |what: i32, v: *const c_void| DwmSetWindowAttribute(h, what as u32, v, 4);
    let (bar, ink) = (color(bar), color(ink));
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const i32 as _);
    set(DWMWA_CAPTION_COLOR, &bar as *const u32 as _);
    set(DWMWA_TEXT_COLOR, &ink as *const u32 as _);
    InvalidateRect(h, null(), 1);
}

type CreateEnvironment = unsafe extern "system" fn(PCWSTR, PCWSTR, *mut c_void, *mut c_void) -> HRESULT;

/// A browser has to show the page. Not when the window is closed already: then nobody wants to see it.
fn give_up(why: &str) {
    if WIN.with_borrow(|w| w.closed) {
        return;
    }
    note(why);
    WIN.with_borrow_mut(|w| w.failed = true);
    unsafe { PostQuitMessage(0) };
}

unsafe fn start_view(h: HWND, url: &str) -> anyhow::Result<()> {
    let dll = crate::win::home()?.join("WebView2Loader.dll");
    let lib = LoadLibraryExW(HSTRING::from(dll.as_os_str()).as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH);
    anyhow::ensure!(!lib.is_null(), "no WebView2 loader");
    let f = GetProcAddress(lib, c"CreateCoreWebView2EnvironmentWithOptions".as_ptr() as _);
    let create: CreateEnvironment = std::mem::transmute(f.ok_or_else(|| anyhow::anyhow!("an odd WebView2 loader"))?);
    let (hw, url) = (windows::Win32::Foundation::HWND(h), HSTRING::from(url));
    let done = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |r, env| {
        let Some(env) = env.filter(|_| r.is_ok()) else {
            give_up(&format!("no WebView2 environment: {r:?}"));
            return Ok(());
        };
        let ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |r, view| {
            match r.and_then(|_| set_up(h, view.ok_or_else(windows::core::Error::empty)?, &url)) {
                Ok(()) => note("the window is Rawafed's own"),
                Err(e) => give_up(&format!("no WebView2 view: {e:?}")),
            }
            Ok(())
        }));
        env.CreateCoreWebView2Controller(hw, &ready).inspect_err(|e| give_up(&format!("no WebView2 view: {e:?}")))
    }));
    let data = HSTRING::from(folder().join("view").as_os_str());
    create(PCWSTR::null(), PCWSTR(data.as_ptr()), null_mut(), done.as_raw()).ok()?;
    Ok(())
}

unsafe fn set_up(h: HWND, c: ICoreWebView2Controller, url: &HSTRING) -> windows::core::Result<()> {
    let page = c.CoreWebView2()?;
    let s = page.Settings()?;
    s.SetAreDevToolsEnabled(false)?;
    s.SetIsStatusBarEnabled(false)?;
    s.SetIsZoomControlEnabled(true)?;
    if let Ok(s) = s.cast::<ICoreWebView2Settings3>() {
        s.SetAreBrowserAcceleratorKeysEnabled(false)?; // no reload, print or find: this is not a browser
    }
    if let (Ok(c), Some(bar)) = (c.cast::<ICoreWebView2Controller2>(), WIN.with_borrow(|w| rgb(&w.kept.bar))) {
        c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: bar[0], G: bar[1], B: bar[2] })?;
    }
    let mut token = 0;
    let told = WebMessageReceivedEventHandler::create(Box::new(move |_, a| {
        let Some(a) = a else { return Ok(()) };
        let mut j = windows::core::PWSTR::null();
        a.WebMessageAsJson(&mut j)?;
        let j = CoTaskMemPWSTR::from(j).to_string();
        let Ok(t) = serde_json::from_str::<Told>(&j) else { return Ok(()) };
        if t.close {
            PostMessageW(h, WM_CLOSE, 0, 0);
        }
        if let (Some(bar), Some(ink)) = (t.bar, t.ink) {
            let k = WIN.with_borrow_mut(|w| {
                (w.kept.bar, w.kept.ink) = (bar, ink);
                w.kept.clone()
            });
            paint_bar(h, &k);
        }
        Ok(())
    }));
    page.add_WebMessageReceived(&told, &mut token)?;
    let title = DocumentTitleChangedEventHandler::create(Box::new(move |page, _| {
        if let Some(page) = page {
            let mut t = windows::core::PWSTR::null();
            page.DocumentTitle(&mut t)?;
            let t = CoTaskMemPWSTR::from(t).to_string();
            if !t.is_empty() && !t.starts_with("127.") {
                SetWindowTextW(h, HSTRING::from(t).as_ptr());
            }
        }
        Ok(())
    }));
    page.add_DocumentTitleChanged(&title, &mut token)?;
    let broken = ProcessFailedEventHandler::create(Box::new(move |page, a| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
        if let Some(a) = a {
            a.ProcessFailedKind(&mut kind)?;
        }
        match (kind, page) {
            (COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, _) => {
                PostMessageW(h, WM_CLOSE, 0, 0);
            }
            (COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, Some(p)) => p.Reload()?,
            _ => {}
        }
        Ok(())
    }));
    page.add_ProcessFailed(&broken, &mut token)?;
    page.Navigate(url)?;
    WIN.with_borrow_mut(|w| w.view = Some(c));
    fit(h);
    SetFocus(h);
    // Up to 0.7 a browser showed the window and kept its files here.
    std::thread::spawn(|| std::fs::remove_dir_all(folder().join("window")));
    Ok(())
}

fn view() -> Option<ICoreWebView2Controller> {
    WIN.with(|w| w.try_borrow().ok().and_then(|w| w.view.clone()))
}

unsafe fn fit(h: HWND) {
    if let Some(v) = view() {
        let mut r = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let _ = v.SetBounds(windows::Win32::Foundation::RECT { left: 0, top: 0, right: r.right, bottom: r.bottom });
        let _ = v.SetIsVisible(IsIconic(h) == 0);
    }
}

unsafe fn keep(h: HWND) {
    let mut p: WINDOWPLACEMENT = std::mem::zeroed();
    p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if GetWindowPlacement(h, &mut p) == 0 {
        return;
    }
    let r = p.rcNormalPosition;
    let k = WIN.with_borrow_mut(|w| {
        w.kept.rect = Some([r.left, r.top, r.right, r.bottom]);
        w.kept.max =
            p.showCmd == SW_SHOWMAXIMIZED as u32 || (p.showCmd == SW_SHOWMINIMIZED as u32 && p.flags & WPF_RESTORETOMAXIMIZED != 0);
        w.kept.clone()
    });
    let _ = std::fs::create_dir_all(folder());
    if let Ok(b) = serde_json::to_vec(&k) {
        let _ = std::fs::write(folder().join("window.json"), b);
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => fit(h),
        WM_MOVE | WM_MOVING => {
            if let Some(v) = view() {
                let _ = v.NotifyParentWindowPositionChanged();
            }
        }
        WM_SETFOCUS => {
            if let Some(v) = view() {
                let _ = v.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            SetWindowPos(h, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            return 0;
        }
        WM_GETMINMAXINFO => {
            let m = &mut *(lp as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(h).max(96) as i32;
            (m.ptMinTrackSize.x, m.ptMinTrackSize.y) = (500 * dpi / 96, 420 * dpi / 96);
            return 0;
        }
        // The colour of the design from the first moment, not a white flash.
        WM_ERASEBKGND => {
            let c = WIN.with(|w| w.try_borrow().ok().and_then(|w| rgb(&w.kept.bar))).unwrap_or([20, 21, 22]);
            let (mut r, b) = (std::mem::zeroed(), CreateSolidBrush(color(c)));
            GetClientRect(h, &mut r);
            FillRect(wp as _, &r, b);
            DeleteObject(b as _);
            return 1;
        }
        WM_CLOSE => {
            keep(h);
            let v = WIN.with_borrow_mut(|w| {
                w.closed = true;
                w.view.take()
            });
            if let Some(v) = v {
                let _ = v.Close();
            }
            DestroyWindow(h);
            return 0;
        }
        WM_DESTROY => {
            RemovePropW(h, PORT);
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(h, msg, wp, lp)
}

/// Without WebView2: the page in a frameless Edge or Chrome window, else in the usual browser.
fn in_browser(url: &str) {
    let vars = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"];
    let exe = ["Microsoft\\Edge\\Application\\msedge.exe", "Google\\Chrome\\Application\\chrome.exe"]
        .iter()
        .flat_map(|e| vars.iter().filter_map(move |v| std::env::var_os(v).map(|d| PathBuf::from(d).join(e))))
        .find(|p| p.exists());
    let done = exe.is_some_and(|e| {
        std::process::Command::new(e)
            .arg(format!("--app={url}"))
            .args(["--window-size=1120,800", "--no-first-run", "--no-default-browser-check"])
            .arg(format!("--user-data-dir={}", folder().join("window").display()))
            .spawn()
            .is_ok()
    });
    if !done {
        let _ = std::process::Command::new("explorer.exe").arg(url).spawn();
    }
}
