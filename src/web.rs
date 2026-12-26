// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! The window's page and the small local API behind it. Only this computer can reach it, and only
//! with the key made at start-up, so other web pages can't press its buttons.
use crate::{config::Mode, core::is_browser, download::State, lang, App};
use axum::{
    extract::{Path, Request, State as St},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{atomic::Ordering::Relaxed, Arc},
};

type S = St<Arc<App>>;

pub fn router(app: Arc<App>) -> Router {
    let api = Router::new()
        .route("/state", get(state))
        .route("/run", post(run))
        .route("/line", post(line))
        .route("/primary", post(primary))
        .route("/app", post(program))
        .route("/test", post(test))
        .route("/download", post(download))
        .route("/download/act", post(act))
        .route("/login", post(login))
        .route("/window", post(window))
        .route("/network", post(network))
        .route("/folder", post(folder))
        .route("/log", get(log_text))
        .route("/remove", post(remove))
        .route("/quit", post(quit))
        .route("/lang", post(language))
        .route("/look", post(design))
        .layer(middleware::from_fn_with_state(app.clone(), guard));
    Router::new()
        .route("/", get(page))
        .route("/lang/{file}", get(texts))
        .route("/{font}", get(font))
        .route("/licenses", get(|| async { include_str!("../ui/licenses.txt") }))
        .nest("/api", api)
        .layer(middleware::from_fn_with_state(app.clone(), host))
        .with_state(app)
}

macro_rules! fonts {
    ($($n:literal)*) => { &[$(($n, include_bytes!(concat!("../ui/", $n)))),*] };
}
const FONTS: &[(&str, &[u8])] = fonts!("head-arabic.woff2" "head-latin.woff2" "head-latin-ext.woff2" "head-cyrillic.woff2" "pixel-arabic.woff2" "pixel-latin.woff2" "pixel-latin-ext.woff2" "pixel-cyrillic.woff2" "text-arabic.woff2" "text-latin.woff2" "text-latin-ext.woff2");
async fn font(Path(f): Path<String>) -> Response {
    match FONTS.iter().find(|x| x.0 == f) {
        Some(x) => ([(header::CONTENT_TYPE, "font/woff2"), (header::CACHE_CONTROL, "max-age=86400")], x.1).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Refuses requests made under another name (DNS rebinding).
async fn host(St(app): S, r: Request, next: Next) -> Response {
    let h = r.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    if h != format!("127.0.0.1:{}", app.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(r).await
}
async fn guard(St(app): S, h: HeaderMap, r: Request, next: Next) -> Response {
    if h.get("x-key").and_then(|k| k.to_str().ok()) != Some(&app.key) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(r).await
}

async fn texts(Path(f): Path<String>) -> Response {
    match f.strip_suffix(".json").and_then(lang::file) {
        Some(t) => ([(header::CONTENT_TYPE, "application/json")], t).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Deserialize)]
struct Language {
    lang: String,
}
async fn language(St(app): S, Json(r): Json<Language>) -> StatusCode {
    if lang::file(&r.lang).is_none() {
        return StatusCode::BAD_REQUEST;
    }
    let mut cfg = app.core.cfg.lock().unwrap();
    cfg.lang = Some(r.lang);
    crate::config::save(&cfg);
    StatusCode::NO_CONTENT
}

/// The designs of the window. The first is the one it comes with.
const LOOKS: [&str; 7] = ["onyx", "pearl", "petra", "emerald", "sapphire", "rum", "arena"];

#[derive(Deserialize)]
struct Look {
    look: String,
}
async fn design(St(app): S, Json(r): Json<Look>) -> StatusCode {
    if !LOOKS.contains(&&*r.look) {
        return StatusCode::BAD_REQUEST;
    }
    let mut cfg = app.core.cfg.lock().unwrap();
    cfg.look = Some(r.look);
    crate::config::save(&cfg);
    StatusCode::NO_CONTENT
}

async fn page(St(app): S) -> impl IntoResponse {
    let look = app.core.cfg.lock().unwrap().look.clone().filter(|l| LOOKS.contains(&&**l)).unwrap_or(LOOKS[0].into());
    let now = lang::current(app.core.cfg.lock().unwrap().lang.as_deref());
    let html = include_str!("../ui/index.html")
        .replacen("data-look=\"onyx\"", &format!("data-look=\"{look}\""), 1)
        .replace("/*LANGS*/{}", &lang::menu())
        .replace("/*LANG*/'en'", &format!("'{now}'"));
    let csp = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src data:; font-src 'self'; frame-ancestors 'none'";
    ([(header::CONTENT_SECURITY_POLICY, csp), (header::REFERRER_POLICY, "no-referrer")], Html(html))
}

async fn state(St(app): S) -> Json<Value> {
    let core = &app.core;
    *core.seen.lock().unwrap() = Some(std::time::Instant::now());
    let conns = core.conns();
    let lines = core.lines.read().unwrap().clone();
    let cfg = core.cfg.lock().unwrap().clone();
    let usable = core.usable();
    let home = core.home_line(&usable).map(|l| l.ad.id.clone());
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    let ls: Vec<Value> = lines
        .iter()
        .map(|l| {
            names.insert(l.ad.id.clone(), l.ad.name.clone());
            let h = l.health.lock().unwrap().clone();
            let c = cfg.lines.get(&l.ad.id).cloned().unwrap_or_default();
            let on = c.enabled.unwrap_or(!l.ad.virt);
            json!({
                "id": l.ad.id, "name": l.ad.name, "desc": l.ad.desc, "kind": l.ad.kind, "ip": l.ad.ip, "virtual": l.ad.virt,
                "on": on, "ok": h.ok, "weak": h.weak, "rtt": h.rtt_ms, "down": h.rx_rate, "up": h.tx_rate, "learned": h.learned,
                "mbps": c.mbps, "cap": c.cap_gb, "cap_day": c.cap_day.clamp(1, 28), "used": core.usage.bytes(&l.ad.id, c.cap_day),
                "full": core.full(&l.ad.id, &c), "outside": h.public_ip,
                "total": l.bytes.rx.load(Relaxed), "home": home.as_ref() == Some(&l.ad.id),
                "streams": conns.iter().filter(|c| c.line.ad.id == l.ad.id && !c.udp).count(),
            })
        })
        .collect();
    let mut apps: BTreeMap<String, (f64, usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for c in conns.iter().filter(|c| &*c.exe != crate::SELF) {
        let a = apps.entry(c.exe.to_string()).or_default();
        a.0 += c.rate();
        a.1 += 1;
        *a.2.entry(c.line.ad.id.clone()).or_default() += 1;
    }
    for exe in cfg.apps.keys() {
        apps.entry(exe.clone()).or_default();
    }
    let mut apps: Vec<_> = apps.into_iter().collect();
    apps.sort_by(|a, b| (b.1 .0.round() as u64 / 50_000, b.1 .1).cmp(&(a.1 .0.round() as u64 / 50_000, a.1 .1)).then(a.0.cmp(&b.0)));
    let apps: Vec<Value> = apps
        .into_iter()
        .take(40)
        .map(|(exe, (rate, n, by))| {
            json!({"exe": exe, "rate": rate, "streams": n, "by": by, "mode": cfg.apps.get(&exe).unwrap_or(&Mode::Auto), "browser": is_browser(&exe)})
        })
        .collect();
    let dl: Vec<Value> = app
        .downloads
        .list
        .lock()
        .unwrap()
        .iter()
        .map(|d| {
            json!({
                "id": d.id, "name": *d.name.lock().unwrap(), "state": *d.state.lock().unwrap(), "size": d.size.load(Relaxed),
                "done": d.done.load(Relaxed), "rate": d.rate.load(Relaxed), "shares": *d.shares.lock().unwrap(),
                "split": d.split.load(Relaxed), "auto": d.streams == 0,
            })
        })
        .collect();
    let tested = core.tested.lock().unwrap().as_ref().filter(|t| t.at.elapsed().as_secs() < 180).map(|t| {
        let lines: Vec<Value> = t.lines.iter().map(|(id, v)| json!({"id": id, "rate": v})).collect();
        json!({"lines": lines, "together": t.together})
    });
    let (running, busy) = match app.engine.try_lock() {
        Ok(e) => (e.as_ref().is_some_and(|e| e.alive()), false),
        Err(_) => (false, true),
    };
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"), "running": running, "busy": busy, "error": *app.error.lock().unwrap(),
        "lines": ls, "apps": apps, "downloads": dl, "testing": core.testing.load(Relaxed), "tested": tested, "primary": cfg.primary,
        "folder": app.folder(), "own_folder": cfg.folder.is_some(), "at_login": *app.at_login.lock().unwrap(), "window": *app.window.lock().unwrap(),
        "window_before": cfg.window_before, "windows": cfg!(windows), "listed": *app.listed.lock().unwrap(),
    }))
}

#[derive(Deserialize)]
struct Run {
    on: bool,
}
async fn run(St(app): S, Json(r): Json<Run>) -> Json<Value> {
    app.set_running(r.on, true).await;
    Json(json!({"error": *app.error.lock().unwrap()}))
}

#[derive(Deserialize)]
struct LineSet {
    id: String,
    on: Option<bool>,
    mbps: Option<f64>,
    cap: Option<f64>,
    cap_day: Option<u8>,
    /// Start counting again from nothing.
    #[serde(default)]
    reset: bool,
}
async fn line(St(app): S, Json(r): Json<LineSet>) -> StatusCode {
    {
        let mut cfg = app.core.cfg.lock().unwrap();
        let l = cfg.lines.entry(r.id.clone()).or_default();
        if r.on.is_some() {
            l.enabled = r.on;
        }
        if let Some(m) = r.mbps {
            l.mbps = if m.is_finite() { m.clamp(0.0, 100_000.0) } else { 0.0 };
        }
        if let Some(g) = r.cap {
            l.cap_gb = if g.is_finite() { g.clamp(0.0, 1_000_000.0) } else { 0.0 };
        }
        if let Some(d) = r.cap_day {
            l.cap_day = d.clamp(1, 28);
        }
        crate::config::save(&cfg);
    }
    if r.reset {
        app.core.usage.reset(&r.id);
    }
    let c = app.core.cfg.lock().unwrap().lines.get(&r.id).cloned().unwrap_or_default();
    if r.on == Some(false) || app.core.full(&r.id, &c) {
        app.core.leave(&r.id);
    }
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Primary {
    id: Option<String>,
}
async fn primary(St(app): S, Json(r): Json<Primary>) -> StatusCode {
    let mut cfg = app.core.cfg.lock().unwrap();
    cfg.primary = r.id;
    crate::config::save(&cfg);
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Program {
    exe: String,
    mode: Mode,
}
async fn program(St(app): S, Json(r): Json<Program>) -> StatusCode {
    app.core.set_mode(&r.exe, r.mode);
    crate::config::save(&app.core.cfg.lock().unwrap());
    StatusCode::NO_CONTENT
}

async fn test(St(app): S) -> StatusCode {
    tokio::spawn(crate::monitor::speed_test(app.core.clone()));
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct NewDownload {
    url: String,
    streams: u32,
}
async fn download(St(app): S, Json(r): Json<NewDownload>) -> Json<Value> {
    let e = app.downloads.add(&app.core, &r.url, r.streams, app.folder()).err().map(|e| e.to_string());
    Json(json!({"error": e}))
}

#[derive(Deserialize)]
struct Act {
    id: u64,
    act: String,
}
async fn act(St(app): S, Json(r): Json<Act>) -> StatusCode {
    let Some(d) = app.downloads.get(r.id) else { return StatusCode::NOT_FOUND };
    match r.act.as_str() {
        "pause" => {
            d.pause();
            let a = app.clone();
            tokio::task::spawn_blocking(move || a.downloads.save());
        }
        "resume" => d.resume(&app.core),
        "remove" => {
            app.downloads.remove(r.id);
            app.downloads.save();
        }
        "show" if *d.state.lock().unwrap() == State::Done => crate::show_file(&d.path.lock().unwrap()),
        _ => return StatusCode::BAD_REQUEST,
    }
    StatusCode::NO_CONTENT
}

/// Start with Windows, or not.
async fn login(St(app): S, Json(r): Json<Run>) -> Json<Value> {
    #[cfg(windows)]
    let e = {
        let a = app.clone();
        tokio::task::spawn_blocking(move || {
            let e = crate::win::set_start_with_windows(r.on).err().map(|e| format!("{e:#}"));
            *a.at_login.lock().unwrap() = crate::win::starts_with_windows();
            e
        })
        .await
        .unwrap_or_else(|e| Some(e.to_string()))
    };
    #[cfg(not(windows))]
    let e = {
        *app.at_login.lock().unwrap() = r.on;
        None::<String>
    };
    Json(json!({"error": e}))
}

/// Lets Windows size the receive window by itself again, or puts back what was set before.
async fn window(St(app): S, Json(r): Json<Run>) -> Json<Value> {
    let now = app.window.lock().unwrap().clone();
    let before = app.core.cfg.lock().unwrap().window_before.clone();
    let to = if r.on { Some("normal".to_string()) } else { before };
    let Some(to) = to else { return Json(json!({"error": "nothing to put back"})) };
    #[cfg(windows)]
    {
        let level = tokio::task::spawn_blocking(move || {
            crate::win::set_window_level(&to);
            crate::win::window_level()
        })
        .await
        .ok()
        .flatten();
        *app.window.lock().unwrap() = level;
    }
    #[cfg(not(windows))]
    {
        *app.window.lock().unwrap() = Some(to);
    }
    let level = app.window.lock().unwrap().clone();
    let ok = (level.as_deref() == Some("normal")) == r.on;
    if ok {
        let mut cfg = app.core.cfg.lock().unwrap();
        cfg.window_before = if r.on { now.filter(|n| n != "normal") } else { None };
        crate::config::save(&cfg);
    }
    Json(json!({"error": if ok { None } else { Some("Windows did not accept the change") }}))
}

/// Opens Windows' own list of adapters, where the merged network is.
async fn network() -> StatusCode {
    #[cfg(windows)]
    tokio::task::spawn_blocking(crate::win::show_networks);
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Folder {
    /// Back to the Downloads folder.
    #[serde(default)]
    reset: bool,
    #[cfg_attr(windows, allow(dead_code))]
    path: Option<std::path::PathBuf>,
}
/// Lets the user choose where downloads go. On Windows the choice is made in Windows' own dialog,
/// not by the page.
async fn folder(St(app): S, Json(r): Json<Folder>) -> Json<Value> {
    let error = |e: Option<String>| Json(json!({"error": e}));
    let to = if r.reset {
        None
    } else {
        #[cfg(windows)]
        {
            let now = app.folder();
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || tx.send(crate::win::pick_folder(&now)));
            match rx.await {
                Ok(Ok(Some(p))) => Some(p),
                Ok(Ok(None)) => return error(None),
                Ok(Err(e)) => return error(Some(format!("{e:#}"))),
                Err(e) => return error(Some(e.to_string())),
            }
        }
        #[cfg(not(windows))]
        r.path
    };
    if let Some(p) = &to {
        let probe = p.join(format!(".rawafed-{:08x}", rand::random::<u32>()));
        let ok = crate::as_user(|| {
            std::fs::OpenOptions::new().write(true).create_new(true).open(&probe)?;
            std::fs::remove_file(&probe)
        });
        if ok.is_err() {
            return error(Some("you can't save in this folder".into()));
        }
    }
    let mut cfg = app.core.cfg.lock().unwrap();
    cfg.folder = to;
    crate::config::save(&cfg);
    error(None)
}

/// The log of this run and the one before, for a bug report.
async fn log_text() -> String {
    let read = |n: &str| std::fs::read(crate::config::dir().join(n)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    #[cfg(windows)]
    let window =
        crate::win::local_data().and_then(|d| std::fs::read_to_string(d.join("Rawafed").join("window.log")).ok()).unwrap_or_default();
    #[cfg(not(windows))]
    let window = "";
    format!("{}\n---\n{}\n---\n{window}", read("log.old.txt"), read("log.txt"))
}

async fn remove(St(app): S) -> StatusCode {
    app.remove.store(true, Relaxed);
    quit(St(app)).await
}

async fn quit(St(app): S) -> StatusCode {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        app.quit.cancel();
    });
    StatusCode::NO_CONTENT
}

#[cfg(test)]
#[test]
fn every_design_is_drawn_and_named() {
    let page = include_str!("../ui/index.html");
    for l in LOOKS {
        assert!(page.contains(&format!("[data-look={l}]{{")) && page.contains(&format!("{l}:['")), "{l}");
        assert!(!lang::text("en", &format!("l_{l}")).is_empty(), "{l}");
    }
}
