// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Link downloads over every line at once, after Plexo's idea: the file is cut into blocks that
//! wait in one queue, every line runs several streams, and each stream takes the next block when it
//! is free, so quicker lines do more of the work. A stream takes about as much as it can bring in a
//! few seconds, and at the end quick lines take over what slow ones would still need long for.
use crate::{
    core::{Core, Line},
    http::Client,
};
use anyhow::{anyhow, bail, ensure, Context as _, Result};
use http_body_util::BodyExt;
use hyper::{header, StatusCode};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use url::Url;

const BLOCK_MAX: u64 = 8 << 20;
const BLOCK_MIN: u64 = 256 << 10;
const MOST: u32 = 32;
const WRITE: usize = 1 << 20;
/// A stream asks for what it brings in about this many seconds.
const BITE_SECS: f64 = 4.0;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase", tag = "kind", content = "why")]
pub enum State {
    Asking,
    Running,
    Paused,
    Done,
    Failed(String),
}

pub struct Block {
    start: u64,
    end: u64,
    /// Everything before this is on disk.
    pos: u64,
    /// Lines of the streams working on it.
    workers: Vec<String>,
    finished: CancellationToken,
}

#[derive(Default, Clone, Serialize)]
pub struct Share {
    pub bytes: u64,
    pub streams: u32,
    pub note: Option<String>,
}

pub struct Download {
    pub id: u64,
    pub url: Url,
    pub streams: u32,
    pub name: Mutex<String>,
    pub dir: PathBuf,
    pub path: Mutex<PathBuf>,
    pub state: Mutex<State>,
    pub size: AtomicU64,
    pub done: AtomicU64,
    pub rate: AtomicU64,
    pub shares: Mutex<BTreeMap<String, Share>>,
    /// The server hands out pieces. Without that, one stream does it all.
    pub split: AtomicBool,
    tag: Mutex<Option<String>>,
    blocks: Mutex<Vec<Block>>,
    /// Bytes per second that one stream brings, per line.
    pace: Mutex<BTreeMap<String, f64>>,
    stop: Mutex<CancellationToken>,
}

#[derive(Default)]
pub struct Downloads {
    pub list: Mutex<Vec<Arc<Download>>>,
    next: AtomicU64,
    loaded: AtomicBool,
}

/// The name is cleaned again when read.
#[derive(Serialize, Deserialize)]
struct Saved {
    id: u64,
    url: Url,
    name: String,
    #[serde(default)]
    dir: Option<PathBuf>,
    streams: u32,
    size: u64,
    tag: Option<String>,
    missing: Vec<(u64, u64)>,
    running: bool,
}

/// What the server says about the link when asked for its first byte.
struct Facts {
    url: Url,
    size: Option<u64>,
    split: bool,
    tag: Option<String>,
    name: Option<String>,
}

impl Downloads {
    pub fn add(&self, core: &Arc<Core>, url: &str, streams: u32, dir: PathBuf) -> Result<()> {
        let url = Url::parse(url.trim()).map_err(|_| anyhow!("this is not a link"))?;
        ensure!(matches!(url.scheme(), "http" | "https"), "only http and https links work");
        ensure!(matches!(streams, 0 | 4 | 8 | 16 | 32), "bad stream count");
        let d = Arc::new(Download {
            id: self.next.fetch_add(1, Relaxed) + 1,
            name: Mutex::new(name_from_url(&url)),
            url,
            streams,
            dir,
            path: Mutex::default(),
            state: Mutex::new(State::Asking),
            size: 0.into(),
            done: 0.into(),
            rate: 0.into(),
            shares: Mutex::default(),
            split: true.into(),
            tag: Mutex::default(),
            blocks: Mutex::default(),
            pace: Mutex::default(),
            stop: Mutex::default(),
        });
        self.list.lock().unwrap().insert(0, d.clone());
        d.run(core.clone());
        Ok(())
    }
    /// Unfinished downloads, written so that nothing it claims to have can be missing from the disk.
    pub fn save(&self) {
        if !self.loaded.load(Relaxed) {
            return; // what is on disk has not been read yet and must not be lost
        }
        let list: Vec<Saved> = self.list.lock().unwrap().iter().rev().filter_map(|d| d.saved()).collect();
        let file = crate::config::dir().join("downloads.json");
        if list.is_empty() {
            let _ = std::fs::remove_file(file);
            return;
        }
        for s in &list {
            if let Some(p) = self.get(s.id).map(|d| part(&d.path.lock().unwrap())) {
                let _ = crate::as_user(|| OpenOptions::new().write(true).open(p)?.sync_data());
            }
        }
        let tmp = file.with_extension("tmp");
        if let Ok(b) = serde_json::to_vec(&list) {
            let _ = std::fs::write(&tmp, b).and_then(|_| std::fs::rename(&tmp, &file));
        }
    }
    /// Brings back what was unfinished when the program or the PC stopped.
    pub fn load(&self, core: &Arc<Core>, dir: &Path) {
        let b = std::fs::read(crate::config::dir().join("downloads.json")).unwrap_or_default();
        for s in serde_json::from_slice::<Vec<Saved>>(&b).unwrap_or_default() {
            let go = s.running;
            let id = self.next.fetch_add(1, Relaxed) + 1;
            let dir = s.dir.clone().unwrap_or_else(|| dir.into());
            let Some(d) = Download::restored(s, id, &dir) else { continue };
            let d = Arc::new(d);
            self.list.lock().unwrap().insert(0, d.clone());
            if go {
                d.resume(core);
            }
        }
        self.loaded.store(true, Relaxed);
    }
    /// A saved list although nothing is unfinished any more.
    pub fn leftover(&self) -> bool {
        self.loaded.load(Relaxed)
            && crate::config::dir().join("downloads.json").exists()
            && self.list.lock().unwrap().iter().all(|d| d.saved().is_none())
    }
    pub fn active(&self) -> bool {
        self.list.lock().unwrap().iter().any(|d| *d.state.lock().unwrap() == State::Running)
    }
    pub fn get(&self, id: u64) -> Option<Arc<Download>> {
        self.list.lock().unwrap().iter().find(|d| d.id == id).cloned()
    }
    /// Takes a download off the list. An unfinished one also loses its partial file.
    pub fn remove(&self, id: u64) {
        let Some(d) = self.get(id) else { return };
        d.stop.lock().unwrap().cancel();
        self.list.lock().unwrap().retain(|x| x.id != id);
        let p = d.path.lock().unwrap().clone();
        if *d.state.lock().unwrap() != State::Done && !p.as_os_str().is_empty() {
            let p = part(&p);
            tokio::task::spawn_blocking(move || {
                // Streams let go of the file within moments.
                for _ in 0..10 {
                    if crate::as_user(|| std::fs::remove_file(&p)).is_ok() || !p.exists() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
            });
        }
    }
}

/// The note browsers leave on a file from the internet, so that Windows checks a program before it
/// runs and Office opens a document protected. The link goes in without passwords or parameters.
#[cfg_attr(not(windows), allow(dead_code))]
fn zone_note(url: &Url) -> String {
    let mut u = url.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_query(None);
    u.set_fragment(None);
    format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={u}\r\n")
}
#[cfg(windows)]
fn mark(path: &Path, url: &Url) -> std::io::Result<()> {
    let mut s = path.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    std::fs::write(PathBuf::from(s), zone_note(url))
}
#[cfg(not(windows))]
fn mark(_: &Path, _: &Url) -> std::io::Result<()> {
    Ok(())
}

fn part(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    s.into()
}

impl Download {
    fn saved(&self) -> Option<Saved> {
        let state = self.state.lock().unwrap().clone();
        if state == State::Done || !self.split.load(Relaxed) || self.path.lock().unwrap().as_os_str().is_empty() {
            return None;
        }
        Some(Saved {
            id: self.id,
            url: self.url.clone(),
            name: self.name.lock().unwrap().clone(),
            dir: Some(self.dir.clone()),
            streams: self.streams,
            size: self.size.load(Relaxed),
            tag: self.tag.lock().unwrap().clone(),
            missing: self.blocks.lock().unwrap().iter().filter(|b| b.pos < b.end).map(|b| (b.pos, b.end)).collect(),
            running: matches!(state, State::Running | State::Asking),
        })
    }

    fn restored(s: Saved, id: u64, dir: &Path) -> Option<Self> {
        let path = dir.join(clean(&s.name));
        let whole = crate::as_user(|| std::fs::metadata(part(&path))).ok()?.len() == s.size;
        let mut missing = s.missing;
        missing.sort();
        let sound = missing.iter().all(|(a, b)| a < b && *b <= s.size) && missing.windows(2).all(|w| w[0].1 <= w[1].0);
        if !whole || !sound || s.size == 0 || !matches!(s.url.scheme(), "http" | "https") {
            return None;
        }
        let left: u64 = missing.iter().map(|(a, b)| b - a).sum();
        let blocks =
            missing.into_iter().map(|(a, b)| Block { start: a, end: b, pos: a, workers: vec![], finished: CancellationToken::new() });
        Some(Self {
            id,
            url: s.url,
            streams: s.streams,
            name: Mutex::new(clean(&s.name)),
            dir: dir.into(),
            path: Mutex::new(path),
            state: Mutex::new(State::Paused),
            size: s.size.into(),
            done: (s.size - left).into(),
            rate: 0.into(),
            shares: Mutex::default(),
            split: true.into(),
            tag: Mutex::new(s.tag),
            blocks: Mutex::new(blocks.collect()),
            pace: Mutex::default(),
            stop: Mutex::default(),
        })
    }

    pub fn pause(&self) {
        let mut st = self.state.lock().unwrap();
        if matches!(*st, State::Running | State::Asking) {
            *st = State::Paused;
            self.stop.lock().unwrap().cancel();
        }
    }
    pub fn resume(self: &Arc<Self>, core: &Arc<Core>) {
        {
            let mut st = self.state.lock().unwrap();
            if !matches!(*st, State::Paused | State::Failed(_)) {
                return;
            }
            *st = State::Asking;
        }
        self.clone().run(core.clone());
    }

    fn run(self: Arc<Self>, core: Arc<Core>) {
        let stop = CancellationToken::new();
        *self.stop.lock().unwrap() = stop.clone();
        for s in self.shares.lock().unwrap().values_mut() {
            s.note = None;
        }
        tokio::spawn(async move {
            let _work = core.work();
            let r = tokio::select! {
                _ = stop.cancelled() => Ok(()),
                r = self.work(&core, &stop) => r,
            };
            let paused = stop.is_cancelled();
            stop.cancel();
            self.rate.store(0, Relaxed);
            for s in self.shares.lock().unwrap().values_mut() {
                s.streams = 0;
            }
            if let Err(e) = r {
                if !paused {
                    log::warn!("download failed: {e:#}");
                    *self.state.lock().unwrap() = State::Failed(format!("{e:#}"));
                }
            }
        });
    }

    async fn work(self: &Arc<Self>, core: &Arc<Core>, stop: &CancellationToken) -> Result<()> {
        if self.path.lock().unwrap().as_os_str().is_empty() {
            let facts = self.ask_any(core).await?;
            if let Some(n) = facts.name {
                *self.name.lock().unwrap() = n;
            }
            let name = self.name.lock().unwrap().clone();
            let (p, f) = crate::as_user(|| {
                std::fs::create_dir_all(&self.dir)?;
                let p = free_name(&self.dir, &name);
                let f = OpenOptions::new().write(true).create_new(true).open(part(&p))?;
                Ok((p, f))
            })
            .context("could not make the file")?;
            *self.name.lock().unwrap() = p.file_name().unwrap().to_string_lossy().into();
            let size = facts.size.unwrap_or(0);
            self.size.store(size, Relaxed);
            self.split.store(facts.split && size > 0, Relaxed);
            *self.tag.lock().unwrap() = facts.tag;
            if self.split.load(Relaxed) {
                sparse(&f);
                f.set_len(size).context("not enough room on the disk")?;
                *self.blocks.lock().unwrap() = cut(size);
            }
            *self.path.lock().unwrap() = p;
        }
        *self.state.lock().unwrap() = State::Running;
        let path = self.path.lock().unwrap().clone();
        let file = Arc::new(crate::as_user(|| OpenOptions::new().write(true).open(part(&path))).context("the partial file is gone")?);
        if self.split.load(Relaxed) {
            self.many(core, stop, file.clone()).await?;
        } else {
            self.single(core, file.clone()).await?;
        }
        drop(file);
        // The last streams may hold the file open for a moment.
        for i in 0.. {
            match crate::as_user(|| std::fs::rename(part(&path), &path)) {
                Ok(()) => break,
                Err(e) if i > 20 => return Err(e).context("could not finish the file"),
                Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
            }
        }
        if let Err(e) = crate::as_user(|| mark(&path, &self.url)) {
            log::warn!("could not mark the file as coming from the internet: {e}");
        }
        *self.state.lock().unwrap() = State::Done;
        // Windows writes the rest out by itself; nudge it, but don't make the person wait for it.
        tokio::task::spawn_blocking(move || crate::as_user(|| OpenOptions::new().write(true).open(&path)?.sync_all()));
        Ok(())
    }

    async fn ask_any(&self, core: &Arc<Core>) -> Result<Facts> {
        let mut last = anyhow!("no network with internet");
        for line in core.usable() {
            match ask(core, &line, &self.url).await {
                Ok(f) => return Ok(f),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Starts and stops groups of streams as lines come and go or are switched on and off.
    async fn many(self: &Arc<Self>, core: &Arc<Core>, stop: &CancellationToken, file: Arc<File>) -> Result<()> {
        struct Group {
            line: Arc<Line>,
            stop: CancellationToken,
            want: Arc<AtomicU32>,
            live: Arc<AtomicU32>,
            got: u64,
            rate: f64,
            before: u32,
            since: Instant,
            settled: bool,
        }
        let mut groups: Vec<Group> = vec![];
        let mut idle = Instant::now();
        let (mut was, mut seen) = (self.done.load(Relaxed), Instant::now());
        loop {
            if self.whole_file() {
                return Ok(());
            }
            let lines = core.usable();
            groups.retain(|g| {
                let keep = !g.stop.is_cancelled() && lines.iter().any(|l| Arc::ptr_eq(l, &g.line));
                if !keep {
                    g.stop.cancel();
                    if let Some(s) = self.shares.lock().unwrap().get_mut(&g.line.ad.id) {
                        s.streams = 0;
                    }
                }
                keep
            });
            for l in &lines {
                let bad = self.shares.lock().unwrap().get(&l.ad.id).is_some_and(|s| s.note.is_some());
                if bad || groups.iter().any(|g| Arc::ptr_eq(&g.line, l)) {
                    continue;
                }
                let speed = core.speed(l);
                let rtt = l.health.lock().unwrap().rtt_ms.unwrap_or(60.0);
                let n = if self.streams == 0 { first_streams(speed, rtt) } else { self.streams };
                if speed > 0.0 {
                    // A fair first guess, so the very first pieces already have the right size.
                    self.pace.lock().unwrap().entry(l.ad.id.clone()).or_insert(speed / n as f64);
                }
                let (want, live) = (Arc::new(AtomicU32::new(n)), Arc::new(AtomicU32::new(0)));
                let st = stop.child_token();
                let got = self.shares.lock().unwrap().entry(l.ad.id.clone()).or_default().bytes;
                tokio::spawn(self.clone().group(core.clone(), l.clone(), want.clone(), live.clone(), st.clone(), file.clone()));
                groups.push(Group {
                    line: l.clone(),
                    stop: st,
                    want,
                    live,
                    got,
                    rate: 0.0,
                    before: n,
                    since: Instant::now(),
                    settled: self.streams != 0,
                });
            }
            for g in groups.iter_mut() {
                let mut sh = self.shares.lock().unwrap();
                let s = sh.entry(g.line.ad.id.clone()).or_default();
                s.streams = g.live.load(Relaxed);
                let secs = g.since.elapsed().as_secs_f64();
                if secs < 2.0 {
                    continue;
                }
                let rate = (s.bytes - g.got) as f64 / secs;
                self.pace.lock().unwrap().insert(g.line.ad.id.clone(), rate / s.streams.max(1) as f64);
                // Auto: more streams while that makes the line quicker, one step back when not.
                let n = g.want.load(Relaxed);
                if !g.settled && s.streams >= n {
                    if g.rate > 0.0 && rate < g.rate * 1.15 {
                        g.want.store(g.before, Relaxed);
                        g.settled = true;
                    } else if n < MOST && rate > 0.0 {
                        g.before = n;
                        g.want.store(n * 2, Relaxed);
                    } else {
                        g.settled = true;
                    }
                    g.rate = rate;
                } else {
                    // The server took fewer than asked: that is its limit.
                    g.settled |= s.streams < n;
                }
                g.got = s.bytes;
                g.since = Instant::now();
            }
            let now = self.done.load(Relaxed);
            let r = (now - was) as f64 / seen.elapsed().as_secs_f64().max(0.05);
            self.rate.store((self.rate.load(Relaxed) as f64 * 0.6 + r * 0.4) as u64, Relaxed);
            if now > was {
                idle = Instant::now();
            }
            (was, seen) = (now, Instant::now());
            if groups.is_empty() {
                let notes: Vec<_> = self.shares.lock().unwrap().values().filter_map(|s| s.note.clone()).collect();
                if !lines.is_empty() && !notes.is_empty() {
                    bail!("{}", notes[0]);
                }
            }
            if idle.elapsed() > Duration::from_secs(90) {
                bail!("nothing arrived for 90 seconds");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// All streams of one line.
    async fn group(
        self: Arc<Self>,
        core: Arc<Core>,
        line: Arc<Line>,
        want: Arc<AtomicU32>,
        live: Arc<AtomicU32>,
        stop: CancellationToken,
        file: Arc<File>,
    ) {
        let quit = |why: String| {
            log::info!("download leaves {}: {why}", line.ad.name);
            if let Some(s) = self.shares.lock().unwrap().get_mut(&line.ad.id) {
                s.note = Some(why);
                s.streams = 0;
            }
            stop.cancel();
        };
        // Each line follows the link by itself: some servers tie the final address to the visitor.
        let mut url = None;
        for i in 0..4 {
            let r = tokio::select! { _ = stop.cancelled() => return, r = ask(&core, &line, &self.url) => r };
            match r {
                Ok(f) if f.split && f.size == Some(self.size.load(Relaxed)) && same(&f.tag, &self.tag.lock().unwrap()) => {
                    url = Some(f.url);
                    break;
                }
                Ok(_) => return quit("the server sends a different file on this network".into()),
                Err(e) if i == 3 => return quit(format!("{e:#}")),
                Err(_) => tokio::time::sleep(Duration::from_secs(1 << i)).await,
            }
        }
        let url = Arc::new(url.unwrap());
        let mut set = tokio::task::JoinSet::new();
        loop {
            while live.load(Relaxed) < want.load(Relaxed) {
                live.fetch_add(1, Relaxed);
                let me = self.clone();
                let (core, line, url, want, live, file) =
                    (core.clone(), line.clone(), url.clone(), want.clone(), live.clone(), file.clone());
                set.spawn(async move {
                    let _count = Live(&live);
                    me.stream(core, line, url, &want, &live, file).await
                });
            }
            tokio::select! {
                _ = stop.cancelled() => return, // dropping the set ends the streams
                _ = line.gone.cancelled() => return stop.cancel(),
                _ = tokio::time::sleep(Duration::from_millis(400)) => {}
                r = set.join_next() => match r {
                    Some(Ok(Err(e))) => return quit(format!("{e:#}")),
                    _ if self.whole_file() => return,
                    _ => {}
                }
            }
        }
    }

    fn whole_file(&self) -> bool {
        self.blocks.lock().unwrap().iter().all(|b| b.pos >= b.end)
    }

    /// One stream: takes blocks until none are left. A stream that the server keeps refusing gives
    /// up its place, so a line settles at the number the server allows. Only the last ones insist.
    async fn stream(
        &self,
        core: Arc<Core>,
        line: Arc<Line>,
        url: Arc<Url>,
        want: &AtomicU32,
        live: &AtomicU32,
        file: Arc<File>,
    ) -> Result<()> {
        let mut client: Option<Client> = None;
        let mut fails = 0;
        loop {
            if live.load(Relaxed) > want.load(Relaxed) {
                return Ok(());
            }
            let Some(claim) = self.claim(&line.ad.id) else {
                if self.whole_file() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
                continue;
            };
            let r = tokio::select! {
                _ = claim.finished.cancelled() => { client = None; Ok(()) }
                r = self.fetch(&core, &line, &url, &claim, &mut client, &file) => r,
            };
            drop(claim);
            let Err(e) = r else {
                fails = 0;
                continue;
            };
            client = None;
            fails += 1;
            log::info!("stream on {} ({} live): {e:#}", line.ad.name, live.load(Relaxed));
            if fails >= 2 && live.load(Relaxed) > 2 {
                want.store((live.load(Relaxed) - 1).max(2), Relaxed);
                return Ok(());
            }
            if fails > 10 {
                return Err(e);
            }
            tokio::time::sleep(Duration::from_millis((300u64 << fails.min(5)).min(8000))).await;
        }
    }

    /// The next free piece, cut to what one stream of this line brings in a few seconds. When none
    /// are free: the piece that would take longest, if this line would be done with it sooner.
    fn claim(&self, line: &str) -> Option<Claim<'_>> {
        let pace = self.pace.lock().unwrap().clone();
        let of = |l: &str| pace.get(l).copied().filter(|p| *p > 0.0);
        let mut bs = self.blocks.lock().unwrap();
        let free = (0..bs.len()).filter(|&i| bs[i].workers.is_empty() && bs[i].pos < bs[i].end).min_by_key(|&i| bs[i].start);
        let i = match free {
            Some(i) => {
                let bite = of(line).map_or(BLOCK_MIN * 2, |p| (p * BITE_SECS) as u64).clamp(BLOCK_MIN, BLOCK_MAX);
                let (pos, end) = (bs[i].pos, bs[i].end);
                if end - pos > bite + BLOCK_MIN {
                    bs[i].end = pos + bite;
                    bs.push(Block { start: pos + bite, end, pos: pos + bite, workers: vec![], finished: CancellationToken::new() });
                }
                i
            }
            None => {
                let mine = of(line)?;
                let eta = |b: &Block| {
                    let best = b.workers.iter().filter_map(|w| of(w)).fold(1000.0, f64::max);
                    (b.end - b.pos) as f64 / best
                };
                (0..bs.len())
                    .filter(|&i| bs[i].pos < bs[i].end && bs[i].workers.len() < 4)
                    .filter(|&i| (bs[i].end - bs[i].pos) as f64 / mine + 0.3 < eta(&bs[i]) * 0.8)
                    .max_by(|&a, &b| eta(&bs[a]).total_cmp(&eta(&bs[b])))?
            }
        };
        bs[i].workers.push(line.to_string());
        Some(Claim { d: self, i, line: line.to_string(), from: bs[i].pos, end: bs[i].end, finished: bs[i].finished.clone() })
    }

    async fn fetch(
        &self,
        core: &Arc<Core>,
        line: &Arc<Line>,
        url: &Url,
        c: &Claim<'_>,
        client: &mut Option<Client>,
        file: &Arc<File>,
    ) -> Result<()> {
        if client.is_none() {
            *client = Some(Client::open(core, line, url, crate::SELF).await?);
        }
        let r = client.as_mut().unwrap().get(url, Some((c.from, c.end - 1))).await?;
        ensure!(r.status() == StatusCode::PARTIAL_CONTENT, "the server said {}", r.status());
        let size = self.size.load(Relaxed);
        ensure!(range_of(r.headers()) == Some((c.from, Some(size))), "the server sent the wrong piece");
        ensure!(same(&tag_of(r.headers()), &self.tag.lock().unwrap()), "the file changed on the server");
        let mut body = r.into_body();
        let mut at = c.from;
        let mut flushed = Instant::now();
        let mut buf = Vec::with_capacity(256 << 10);
        while at + (buf.len() as u64) < c.end {
            let f = tokio::time::timeout(Duration::from_secs(10), body.frame()).await.context("the stream stalled")?;
            let f = f.context("the connection closed early")??;
            let Ok(data) = f.into_data() else { continue };
            buf.extend_from_slice(&data);
            let left = (c.end - at) as usize;
            if buf.len() >= WRITE || buf.len() >= left || (buf.len() >= 64 << 10 && flushed.elapsed() > Duration::from_millis(700)) {
                flushed = Instant::now();
                buf.truncate(left);
                let n = buf.len() as u64;
                let (f, b) = (file.clone(), std::mem::take(&mut buf));
                buf = tokio::task::spawn_blocking(move || write_at(&f, &b, at).map(|_| b)).await?.context("could not write to the disk")?;
                buf.clear();
                at += n;
                let new = self.landed(c.i, at);
                if let Some(s) = self.shares.lock().unwrap().get_mut(&line.ad.id) {
                    s.bytes += new;
                }
            }
        }
        // Read the end of the reply so the connection can serve the next block.
        while let Some(f) = body.frame().await {
            f?;
        }
        Ok(())
    }

    /// Block `i` is on disk up to `at`. Returns how much of that is new (two streams may race).
    fn landed(&self, i: usize, at: u64) -> u64 {
        let mut bs = self.blocks.lock().unwrap();
        let b = &mut bs[i];
        let new = at.saturating_sub(b.pos);
        b.pos = b.pos.max(at);
        self.done.fetch_add(new, Relaxed);
        if b.pos >= b.end {
            b.finished.cancel();
        }
        new
    }

    /// For servers that only send a file whole.
    async fn single(&self, core: &Arc<Core>, file: Arc<File>) -> Result<()> {
        let mut last = anyhow!("no network with internet");
        for (i, line) in core.usable().into_iter().cycle().take(4).enumerate() {
            if i > 0 {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            self.done.store(0, Relaxed);
            {
                let mut sh = self.shares.lock().unwrap();
                sh.clear();
                sh.insert(line.ad.id.clone(), Share { streams: 1, ..Default::default() });
            }
            match self.whole(core, &line, &file).await {
                Ok(()) => return Ok(()),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn whole(&self, core: &Arc<Core>, line: &Arc<Line>, file: &Arc<File>) -> Result<()> {
        file.set_len(0)?;
        let (_client, r, _) = follow(core, line, &self.url, None).await?;
        ensure!(r.status().is_success(), "the server said {}", r.status());
        let size = length_of(r.headers());
        self.size.store(size.unwrap_or(0), Relaxed);
        let mut body = r.into_body();
        let (mut at, mut was, mut t) = (0u64, 0u64, Instant::now());
        while let Some(f) = tokio::time::timeout(Duration::from_secs(30), body.frame()).await.context("the stream stalled")? {
            let Ok(data) = f?.into_data() else { continue };
            let n = data.len() as u64;
            let f = file.clone();
            tokio::task::spawn_blocking(move || write_at(&f, &data, at)).await?.context("could not write to the disk")?;
            at += n;
            self.done.store(at, Relaxed);
            if let Some(s) = self.shares.lock().unwrap().get_mut(&line.ad.id) {
                s.bytes = at;
            }
            if t.elapsed() > Duration::from_millis(500) {
                self.rate.store(((at - was) as f64 / t.elapsed().as_secs_f64()) as u64, Relaxed);
                (was, t) = (at, Instant::now());
            }
        }
        ensure!(size.is_none_or(|s| s == at), "the connection closed early");
        self.size.store(at, Relaxed);
        Ok(())
    }
}

struct Claim<'a> {
    d: &'a Download,
    i: usize,
    line: String,
    from: u64,
    end: u64,
    finished: CancellationToken,
}
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let w = &mut self.d.blocks.lock().unwrap()[self.i].workers;
        if let Some(k) = w.iter().position(|l| *l == self.line) {
            w.swap_remove(k);
        }
    }
}

/// Counts a running stream for as long as it exists.
struct Live<'a>(&'a AtomicU32);
impl Drop for Live<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

/// How many streams a line starts with. Windows may hold one connection to 64 KB per round trip,
/// so a quick or far line needs more of them to fill up; a slow one is only clogged by many.
fn first_streams(speed: f64, rtt_ms: f64) -> u32 {
    if speed <= 0.0 {
        return 8;
    }
    let need = speed * 1.3 * (rtt_ms.clamp(20.0, 300.0) / 1000.0) / 65536.0;
    (need.ceil() as u32).clamp(6, 16)
}

/// Lets blocks land anywhere in a big file without Windows first filling all before them with zeros.
#[cfg(windows)]
fn sparse(f: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::{Ioctl::FSCTL_SET_SPARSE, IO::DeviceIoControl};
    let mut n = 0;
    unsafe {
        DeviceIoControl(f.as_raw_handle(), FSCTL_SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut n, std::ptr::null_mut())
    };
}
#[cfg(not(windows))]
fn sparse(_: &File) {}

fn cut(size: u64) -> Vec<Block> {
    (0..size.div_ceil(BLOCK_MAX))
        .map(|i| i * BLOCK_MAX)
        .map(|a| Block { start: a, end: (a + BLOCK_MAX).min(size), pos: a, workers: vec![], finished: CancellationToken::new() })
        .collect()
}

/// Sends the request and follows redirects.
async fn follow(
    core: &Arc<Core>,
    line: &Arc<Line>,
    url: &Url,
    range: Option<(u64, u64)>,
) -> Result<(Client, hyper::Response<hyper::body::Incoming>, Url)> {
    let mut url = url.clone();
    for _ in 0..10 {
        let mut c = Client::open(core, line, &url, crate::SELF).await?;
        let r = c.get(&url, range).await?;
        if !r.status().is_redirection() {
            return Ok((c, r, url));
        }
        let to = r.headers().get(header::LOCATION).context("a redirect to nowhere")?;
        url = url.join(&String::from_utf8_lossy(to.as_bytes()))?;
    }
    bail!("too many redirects")
}

async fn ask(core: &Arc<Core>, line: &Arc<Line>, url: &Url) -> Result<Facts> {
    let (_c, r, url) = follow(core, line, url, Some((0, 0))).await?;
    let h = r.headers();
    ensure!(r.status().is_success() || r.status() == StatusCode::RANGE_NOT_SATISFIABLE, "the server said {}", r.status());
    let range = range_of(h).filter(|_| r.status() == StatusCode::PARTIAL_CONTENT);
    let size = match range {
        Some((0, s)) => s,
        _ => length_of(h).filter(|_| r.status() == StatusCode::OK),
    };
    let name = h
        .get(header::CONTENT_DISPOSITION)
        .and_then(|v| name_from_header(&String::from_utf8_lossy(v.as_bytes())))
        .or_else(|| Some(name_from_url(&url)));
    Ok(Facts { size, split: matches!(range, Some((0, Some(_)))), tag: tag_of(h), name, url: url.clone() })
}

fn length_of(h: &header::HeaderMap) -> Option<u64> {
    h.get(header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}
/// (first byte, whole size) of a `Content-Range`.
fn range_of(h: &header::HeaderMap) -> Option<(u64, Option<u64>)> {
    let v = h.get(header::CONTENT_RANGE)?.to_str().ok()?.trim().strip_prefix("bytes ")?;
    let (r, size) = v.split_once('/')?;
    Some((r.split_once('-')?.0.trim().parse().ok()?, size.trim().parse().ok()))
}
/// Only a strong tag tells two files apart; servers of one CDN may differ in the rest.
fn tag_of(h: &header::HeaderMap) -> Option<String> {
    h.get(header::ETAG)?.to_str().ok().filter(|t| !t.starts_with("W/")).map(Into::into)
}
fn same(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let hex =
            (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}
fn name_from_url(u: &Url) -> String {
    clean(&unescape(u.path().rsplit('/').next().unwrap_or("")))
}
fn name_from_header(v: &str) -> Option<String> {
    let mut plain = None;
    for p in v.split(';').skip(1) {
        let Some((k, x)) = p.split_once('=') else { continue };
        let x = x.trim().trim_matches('"');
        match k.trim().to_ascii_lowercase().as_str() {
            "filename*" => return Some(clean(&unescape(x.rsplit("''").next()?))),
            "filename" => plain = Some(clean(x)),
            _ => {}
        }
    }
    plain
}
/// A name from the internet made safe to use as a file name: no folders, nothing Windows reserves.
fn clean(n: &str) -> String {
    let n: String = n
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .take(150)
        .collect();
    let n = n.trim_matches([' ', '.']).to_string();
    let stem = n.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    let device =
        matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    match (n.is_empty(), device) {
        (true, _) => "download".into(),
        (_, true) => format!("_{n}"),
        _ => n,
    }
}
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (0..)
        .map(|i| dir.join(if i == 0 { name.to_string() } else { format!("{stem} ({i}){ext}") }))
        .find(|p| !p.exists() && !part(p).exists())
        .unwrap()
}

#[cfg(windows)]
fn write_at(f: &File, mut b: &[u8], mut at: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !b.is_empty() {
        let n = f.seek_write(b, at)?;
        b = &b[n..];
        at += n as u64;
    }
    Ok(())
}
#[cfg(unix)]
fn write_at(f: &File, b: &[u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, b, at)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_safe() {
        assert_eq!(clean("..\\..\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(clean("../../etc/passwd"), "passwd");
        assert_eq!(clean("a:b?.zip"), "a_b_.zip");
        assert_eq!(clean("con.txt"), "_con.txt");
        assert_eq!(clean(" .. "), "download");
        assert_eq!(name_from_header("attachment; filename=\"x.zip\"; filename*=UTF-8''%D9%85%D9%84%D9%81.zip").unwrap(), "ملف.zip");
        assert_eq!(name_from_header("attachment; filename=\"..\\..\\a.exe\"").unwrap(), "a.exe");
        assert_eq!(name_from_url(&Url::parse("https://h/a/b%2F..%2Fc.iso?x=1").unwrap()), "c.iso");
    }
    #[test]
    fn blocks_cover_the_file() {
        for size in [1, BLOCK_MIN, BLOCK_MIN + 1, 700 << 20, (5 << 30) + 7] {
            let b = cut(size);
            assert_eq!((b[0].start, b.last().unwrap().end), (0, size));
            assert!(b.windows(2).all(|w| w[0].end == w[1].start));
            assert!(b.iter().all(|b| b.end - b.start <= BLOCK_MAX));
        }
    }
    fn job(size: u64, pace: &[(&str, f64)]) -> Download {
        Download {
            id: 1,
            url: Url::parse("http://h/f").unwrap(),
            streams: 0,
            name: Mutex::default(),
            dir: PathBuf::new(),
            path: Mutex::default(),
            state: Mutex::new(State::Running),
            size: size.into(),
            done: 0.into(),
            rate: 0.into(),
            shares: Mutex::default(),
            split: true.into(),
            tag: Mutex::default(),
            blocks: Mutex::new(cut(size)),
            pace: Mutex::new(pace.iter().map(|(l, p)| (l.to_string(), *p)).collect()),
            stop: Mutex::default(),
        }
    }
    #[test]
    fn saved_downloads_come_back_and_bad_ones_do_not() {
        let dir = std::env::temp_dir().join(format!("raw-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let size = 20u64 << 20;
        let mut d = job(size, &[("a", 1e6)]);
        *d.name.get_mut().unwrap() = "f.bin".into();
        *d.path.get_mut().unwrap() = dir.join("f.bin");
        File::create(dir.join("f.bin.part")).unwrap().set_len(size).unwrap();
        let c = d.claim("a").unwrap();
        d.landed(c.i, 1_000_000);
        drop(c);
        let again = |f: &dyn Fn(&mut Saved)| {
            let mut s = d.saved().unwrap();
            f(&mut s);
            Download::restored(s, 9, &dir)
        };
        let b = again(&|_| {}).unwrap();
        assert_eq!(b.done.load(Relaxed), 1_000_000);
        while let Some(c) = b.claim("a") {
            b.landed(c.i, c.end);
        }
        assert_eq!(b.done.load(Relaxed), size);
        assert!(again(&|s| s.missing.push((0, size))).is_none()); // overlaps
        assert!(again(&|s| s.missing.push((size, size + 5))).is_none());
        assert!(again(&|s| s.name = "..\\..\\x".into()).is_none()); // other folder: no such file here
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn start_fits_the_line() {
        assert_eq!(first_streams(0.0, 50.0), 8);
        assert_eq!(first_streams(9e6, 70.0), 13);
        assert_eq!(first_streams(7e5, 90.0), 6);
    }
    #[test]
    fn slow_lines_take_small_pieces() {
        let d = job(100 << 20, &[("fast", 1e6), ("slow", 5e4)]);
        let (f, s) = (d.claim("fast").unwrap(), d.claim("slow").unwrap());
        assert_eq!((f.end - f.from, s.end - s.from), (4_000_000, BLOCK_MIN));
        assert_eq!(f.end, s.from);
    }
    #[test]
    fn only_a_quicker_line_takes_over() {
        let d = job(BLOCK_MIN, &[("fast", 1e6), ("slow", 5e4)]);
        let s = d.claim("slow").unwrap();
        assert!(d.claim("slow").is_none());
        assert_eq!(d.claim("fast").unwrap().from, s.from);
        d.landed(0, BLOCK_MIN);
        assert!(s.finished.is_cancelled() && d.whole_file());
        drop(s);
        assert!(d.blocks.lock().unwrap()[0].workers.is_empty());
    }
    #[test]
    fn pieces_never_leave_a_hole() {
        let d = job((37 << 20) + 5, &[("a", 3e5), ("b", 9e5)]);
        while let Some(c) = d.claim(if rand::random() { "a" } else { "b" }) {
            d.landed(c.i, c.end);
        }
        assert!(d.whole_file());
        assert_eq!(d.done.load(Relaxed), (37 << 20) + 5);
    }
}
