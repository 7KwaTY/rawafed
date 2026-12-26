// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Rawafed: uses every network the PC is connected to, at the same time.
mod adapters;
mod config;
mod core;
mod dns;
mod download;
mod engine;
mod http;
mod lang;
mod monitor;
mod net;
mod proc;
mod usage;
mod web;
#[cfg(windows)]
mod win;
#[cfg(windows)]
mod window;

use std::{
    future::IntoFuture,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

/// Label of the program's own connections.
pub const SELF: &str = "rawafed";

pub struct App {
    pub core: Arc<core::Core>,
    pub downloads: download::Downloads,
    pub engine: tokio::sync::Mutex<Option<engine::Running>>,
    pub error: Mutex<Option<String>>,
    /// The user's Downloads folder, used unless another one was chosen.
    pub downloads_folder: PathBuf,
    /// Windows' receive-window setting, where it could be read.
    pub window: Mutex<Option<String>>,
    pub at_login: Mutex<bool>,
    /// Does Windows list the merged network, and with internet?
    pub listed: Mutex<Option<bool>>,
    pub port: u16,
    pub key: String,
    pub quit: CancellationToken,
    /// Take everything off this PC on the way out.
    pub remove: std::sync::atomic::AtomicBool,
    merging: Mutex<Option<core::Working>>,
}

impl App {
    pub fn folder(&self) -> PathBuf {
        self.core.cfg.lock().unwrap().folder.clone().unwrap_or_else(|| self.downloads_folder.clone())
    }
    pub async fn set_running(&self, on: bool, remember: bool) {
        let mut e = self.engine.lock().await;
        *self.error.lock().unwrap() = None;
        if let Some(r) = e.take() {
            if on && r.alive() {
                *e = Some(r);
                return;
            }
            r.stop().await;
            *self.merging.lock().unwrap() = None;
            log::info!("merging stopped");
        }
        if on {
            match engine::start(self.core.clone()).await {
                Ok(r) => {
                    log::info!("merging started");
                    *self.merging.lock().unwrap() = Some(self.core.work());
                    *e = Some(r);
                }
                Err(err) => {
                    log::error!("could not start: {err:#}");
                    *self.error.lock().unwrap() = Some(format!("{err:#}"));
                }
            }
        }
        if remember {
            let mut c = self.core.cfg.lock().unwrap();
            c.running = on && e.is_some();
            config::save(&c);
        }
    }
}

/// Servers used to check a line. Tests point them at their own.
pub fn probe_targets() -> Vec<SocketAddr> {
    match std::env::var("RAWAFED_PROBE") {
        Ok(v) => v.split(',').filter_map(|s| s.parse().ok()).collect(),
        Err(_) => ["1.1.1.1:443", "8.8.8.8:443", "9.9.9.9:443"].iter().map(|s| s.parse().unwrap()).collect(),
    }
}
/// Files for the speed test, on several servers: each of them turns people away who ask too often,
/// and one that does must not make a network look dead.
pub fn test_urls() -> Vec<String> {
    let own = [
        "https://speed.cloudflare.com/__down?bytes=25000000",
        "https://fsn1-speed.hetzner.com/100MB.bin",
        "http://speedtest.fra1.de.leaseweb.net/100mb.bin",
        "https://hel1-speed.hetzner.com/100MB.bin",
        "http://speedtest.ams1.nl.leaseweb.net/100mb.bin",
    ];
    match std::env::var("RAWAFED_TEST_URL") {
        Ok(v) => v.split(',').map(str::to_string).collect(),
        Err(_) => own.map(str::to_string).to_vec(),
    }
}

/// For a small sample that shows whether a line really carries data: tried in turn.
pub fn sample_urls() -> Vec<String> {
    let mut u = test_urls();
    if u.len() > 3 {
        u[0] = "https://speed.cloudflare.com/__down?bytes=262144".into();
    }
    u.truncate(3);
    u
}

/// Does something with files with the rights of the signed-in user.
#[cfg(windows)]
pub use win::as_user;
#[cfg(not(windows))]
pub fn as_user<T>(f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    f()
}

pub fn show_file(p: &Path) {
    #[cfg(windows)]
    win::show_file(p);
    #[cfg(not(windows))]
    let _ = p;
}

/// Days since 1970 as a calendar date.
fn date(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as u64, m, doy - (153 * mp + 2) / 5 + 1)
}

/// The log and how much is in it. It stops at a size that is still easy to send.
struct Log(Mutex<(std::fs::File, usize)>);
const LOG_MOST: usize = 4 << 20;
impl log::Log for Log {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.target().starts_with("Rawafed")
            || (m.level() <= log::Level::Warn && !m.target().starts_with("ipstack"))
            || log::max_level() >= log::Level::Debug
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            use std::io::Write;
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
            let (y, m, d) = date(t / 86400);
            let line = format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02} {} {}", t / 3600 % 24, t / 60 % 60, t % 60, r.level(), r.args());
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if g.1 < LOG_MOST {
                g.1 += line.len() + 1;
                let _ = writeln!(g.0, "{line}");
            }
        }
    }
    fn flush(&self) {}
}

fn main() {
    #[cfg(windows)]
    {
        let args: Vec<String> = std::env::args().collect();
        if let [_, a, url] = &args[..] {
            if a == "--window" {
                return window::run(url);
            }
        }
        if !win::elevated() {
            // Only the window is wanted when the program already works. That takes no rights.
            if let Some(w) = win::at_work().filter(|w| w.same_version) {
                return window::run(&w.url);
            }
            if args.iter().any(|a| a == "--asked") {
                return win::message(&win::say("rights"));
            }
            return win::ask_for_rights();
        }
        win::hold_exe();
        if let Err(e) = win::data_dir() {
            return win::message(&format!("{e:#}"));
        }
    }
    #[cfg(windows)]
    if let Some(w) = win::already_running() {
        if w.same_version || !win::take_over(&w.url) {
            return win::open_window(&w.url);
        }
    }
    #[cfg(windows)]
    if win::old_version_running() {
        return win::message(&win::say("older"));
    }
    let cut_off = config::dir().join("window.txt").exists();
    let _ = std::fs::rename(config::dir().join("log.txt"), config::dir().join("log.old.txt"));
    if let Ok(f) = std::fs::File::create(config::dir().join("log.txt")) {
        let _ = log::set_boxed_logger(Box::new(Log(Mutex::new((f, 0)))));
        log::set_max_level(if std::env::var_os("RAWAFED_DEBUG").is_some() { log::LevelFilter::Debug } else { log::LevelFilter::Info });
    }
    std::panic::set_hook(Box::new(|p| log::error!("{p}")));
    log::info!("Rawafed {}", env!("CARGO_PKG_VERSION"));
    #[cfg(windows)]
    win::move_old_settings();
    if cut_off {
        log::info!("the last run did not end by itself: the PC went off or the program was ended");
    }
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    if let Err(e) = rt.block_on(run()) {
        log::error!("{e:#}");
        #[cfg(windows)]
        win::message(&format!("{e:#}"));
        #[cfg(not(windows))]
        eprintln!("{e:#}");
    }
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
}

async fn run() -> anyhow::Result<()> {
    let port = std::env::var("RAWAFED_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(0u16);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let port = listener.local_addr()?.port();
    let key: String = rand::random::<[u8; 16]>().iter().map(|b| format!("{b:02x}")).collect();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    let folder = home.join("Downloads");
    #[cfg(windows)]
    let folder = win::downloads().unwrap_or(folder);
    log::info!("downloads go to {}", folder.display());
    let app = Arc::new(App {
        core: core::Core::with(config::load(), usage::Usage::load()),
        downloads: Default::default(),
        engine: Default::default(),
        error: Default::default(),
        downloads_folder: folder.clone(),
        window: Default::default(),
        at_login: Default::default(),
        listed: Default::default(),
        port,
        key: key.clone(),
        quit: CancellationToken::new(),
        remove: Default::default(),
        merging: Default::default(),
    });
    // The key travels after '#', which browsers never send anywhere.
    let url = format!("http://127.0.0.1:{port}/#{key}");
    std::fs::write(config::dir().join("window.txt"), format!("{url}\n{}", env!("CARGO_PKG_VERSION")))?;
    app.core.update_lines(tokio::task::spawn_blocking(adapters::list).await?);
    monitor::spawn(app.core.clone());
    let a = app.clone();
    tokio::spawn(async move {
        // Started with Windows, the program can be here before the desktop is.
        #[cfg(windows)]
        while !win::desktop_ready() {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        a.downloads.load(&a.core, &folder);
    });
    let a = app.clone();
    tokio::spawn(async move {
        let mut was = false;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let now = a.downloads.active() || a.downloads.leftover();
            if std::mem::replace(&mut was, now) || now {
                let a = a.clone();
                let _ = tokio::task::spawn_blocking(move || a.downloads.save()).await;
            }
        }
    });
    #[cfg(windows)]
    {
        let a = app.clone();
        tokio::task::spawn_blocking(move || {
            *a.window.lock().unwrap() = win::window_level();
            let on = win::starts_with_windows();
            *a.at_login.lock().unwrap() = on;
            log::info!("receive window: {:?}, starts with Windows: {on}", a.window.lock().unwrap());
            if on {
                // Opened a newer copy by hand: the start-up copy follows.
                if let Err(e) = win::install_copy() {
                    log::warn!("{e:#}");
                }
            }
        });
    }
    #[cfg(windows)]
    {
        let a = app.clone();
        std::thread::spawn(move || {
            let mut last = None;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let on = a.engine.try_lock().is_ok_and(|e| e.as_ref().is_some_and(|e| e.alive()));
                let now = if on { win::shown_in_windows().map_err(|e| e.to_string()) } else { Ok(None) };
                if last.as_ref() != Some(&now) {
                    match &now {
                        Ok(Some(s)) => log::info!("Windows lists the network {:?}, internet: {}", s.name, s.internet),
                        Ok(None) if on => log::info!("Windows does not list the merged network yet"),
                        Ok(None) => {}
                        Err(e) => log::warn!("no list of networks from Windows: {e}"),
                    }
                    *a.listed.lock().unwrap() = now.as_ref().ok().and_then(|s| s.as_ref()).map(|s| s.internet);
                    last = Some(now);
                }
            }
        });
    }
    let server = tokio::spawn(axum::serve(listener, web::router(app.clone())).into_future());
    let resume = app.core.cfg.lock().unwrap().running;
    if resume {
        app.set_running(true, false).await;
    }
    let a = app.clone();
    tokio::spawn(async move {
        // The virtual adapter can be taken away under us (a driver update, another program).
        for _ in 0..20 {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if a.engine.lock().await.as_ref().is_some_and(|e| !e.alive()) {
                    break;
                }
            }
            log::warn!("merging ended by itself, starting again");
            a.set_running(true, false).await;
        }
    });
    #[cfg(windows)]
    {
        win::tray(url.clone(), app.quit.clone());
        if !std::env::args().any(|a| a == "--quiet") {
            win::open_window(&url);
        }
    }
    #[cfg(not(windows))]
    println!("{url}");
    tokio::select! {
        _ = app.quit.cancelled() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    #[cfg(windows)]
    win::tray_gone();
    app.core.store_learned();
    app.core.usage.save();
    app.downloads.save();
    app.set_running(false, false).await;
    let _ = std::fs::remove_file(config::dir().join("window.txt"));
    server.abort();
    #[cfg(windows)]
    if !app.remove.load(std::sync::atomic::Ordering::Relaxed) {
        window::close_all();
    }
    #[cfg(windows)]
    if app.remove.load(std::sync::atomic::Ordering::Relaxed) {
        let before = app.core.cfg.lock().unwrap().window_before.clone();
        let _ = tokio::task::spawn_blocking(move || win::remove_all(before.as_deref())).await;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn dates() {
    assert_eq!(date(0), (1970, 1, 1));
    assert_eq!(date(20_812), (2026, 12, 25));
    assert_eq!(date(19_782), (2024, 2, 29));
}
