// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Shared state: the lines (networks), the live connections, and the rule that picks a line.
use crate::config::{Config, LineCfg, Mode};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// One network adapter that has its own way out to the internet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub kind: &'static str,
    pub index: u32,
    pub ip: Ipv4Addr,
    pub dns: Vec<Ipv4Addr>,
    /// VPN or virtual adapter: off unless the user turns it on.
    pub virt: bool,
}

#[derive(Default)]
pub struct Counters {
    pub rx: AtomicU64,
    pub tx: AtomicU64,
}

#[derive(Clone, Debug, Default)]
pub struct Health {
    /// None until the first check ends.
    pub ok: Option<bool>,
    /// Answers, but hardly lets any data through. Left out until that changes.
    pub weak: bool,
    pub fails: u32,
    pub rtt_ms: Option<f64>,
    pub rx_rate: f64,
    pub tx_rate: f64,
    pub learned: f64,
    /// When real traffic last showed that the line is fine, so it needs no test.
    pub proved: Option<Instant>,
    pub public_ip: Option<String>,
    /// A first sample has been taken, so `weak` means something.
    pub looked: bool,
    last: (u64, u64),
}

pub struct Line {
    pub ad: Adapter,
    pub bytes: Arc<Counters>,
    pub health: Mutex<Health>,
    /// Fires when the adapter goes away, so its connections close at once and programs reconnect.
    pub gone: CancellationToken,
    /// Asks for a closer look at the line right away.
    pub poke: tokio::sync::Notify,
}

pub struct Conn {
    pub id: u64,
    pub line: Arc<Line>,
    pub exe: Arc<str>,
    pub dst: SocketAddr,
    pub udp: bool,
    pub born: Instant,
    pub bytes: Counters,
    /// How long to wait for the server before also trying another line.
    pub patience: Duration,
    /// Set when the user moves the program to another line: it has to connect again.
    pub moved: CancellationToken,
    rate: AtomicU64,
    last: AtomicU64,
    core: Arc<Core>,
}

impl Conn {
    pub fn add_rx(&self, n: usize) {
        self.bytes.rx.fetch_add(n as u64, Relaxed);
        self.line.bytes.rx.fetch_add(n as u64, Relaxed);
    }
    pub fn add_tx(&self, n: usize) {
        self.bytes.tx.fetch_add(n as u64, Relaxed);
        self.line.bytes.tx.fetch_add(n as u64, Relaxed);
    }
    pub fn rate(&self) -> f64 {
        self.rate.load(Relaxed) as f64
    }
    /// Load on its line: 1 when carrying data, half when too new to tell, 0 for an idle one.
    fn load(&self) -> f64 {
        match () {
            _ if self.udp => 0.0,
            _ if self.rate() > 8_000.0 => 1.0,
            _ if self.born.elapsed() < Duration::from_secs(3) => 0.5,
            _ => 0.0,
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.core.conns.lock().unwrap().remove(&self.id);
    }
}

pub struct Core {
    pub cfg: Mutex<Config>,
    pub lines: RwLock<Vec<Arc<Line>>>,
    conns: Mutex<HashMap<u64, std::sync::Weak<Conn>>>,
    next: AtomicU64,
    /// Line that carries games, calls and ordinary browsing. Kept while it works.
    home: Mutex<Option<String>>,
    pub testing: AtomicBool,
    pub usage: crate::usage::Usage,
    /// Merging, downloads and tests under way. With none, and nobody looking, lines are left alone.
    work: AtomicU32,
    /// When the window last asked for the state.
    pub seen: Mutex<Option<Instant>>,
    /// Addresses of web speed tests, noted as their names are looked up.
    test_sites: Mutex<HashMap<IpAddr, Instant>>,
    /// When a program's connections were last shared out again.
    shared: Mutex<HashMap<Arc<str>, Instant>>,
    pub tested: Mutex<Option<Tested>>,
}

/// What the last speed test found: bytes per second for each line, and for all at the same moment.
pub struct Tested {
    pub lines: Vec<(String, f64)>,
    pub together: f64,
    pub at: Instant,
}

/// Something that needs the lines watched, for as long as it exists.
pub struct Working(Arc<Core>);
impl Drop for Working {
    fn drop(&mut self) {
        self.0.work.fetch_sub(1, Relaxed);
    }
}

const HEAVY: f64 = 1_000_000.0; // bytes/s to one site before a browser is allowed to spread

const BROWSERS: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "brave.exe",
    "vivaldi.exe",
    "zen.exe",
    "arc.exe",
    "chromium.exe",
    "librewolf.exe",
    "waterfox.exe",
    "thorium.exe",
    "browser.exe",
    "iexplore.exe",
    "msedgewebview2.exe",
];

/// Downloaders that open many connections and calmly open one again when it closes.
const LOADERS: &[&str] = &[
    "steam.exe",
    "battle.net.exe",
    "agent.exe",
    "epicgameslauncher.exe",
    "eadesktop.exe",
    "eabackgroundservice.exe",
    "origin.exe",
    "upc.exe",
    "ubisoftconnect.exe",
    "riotclientservices.exe",
    "galaxyclient.exe",
    "idman.exe",
    "fdm.exe",
    "abdownloadmanager.exe",
    "qbittorrent.exe",
];

/// Where a line is: its card may join another network, with another speed.
fn net_of(ad: &Adapter) -> String {
    let o = ad.ip.octets();
    format!("{}.{}.{}", o[0], o[1], o[2])
}

pub fn is_browser(exe: &str) -> bool {
    BROWSERS.contains(&exe)
}

/// Is a line at this speed (bytes/s) more of a burden than a help beside the quickest one? What it
/// adds is not felt, but every connection that lands on it is.
pub fn too_slow(speed: f64, top: f64) -> bool {
    speed < 8_000.0 || (speed < 250_000.0 && speed < top * 0.05)
}

/// Weighted least-connections: the line whose load is lowest for its speed gets the next one.
/// `cands` holds (speed in bytes/s or 0 when unknown, load in connections).
pub fn choose(cands: &[(f64, f64)]) -> Option<usize> {
    let known: Vec<f64> = cands.iter().map(|c| c.0).filter(|w| *w > 0.0).collect();
    let avg = if known.is_empty() { 1.0 } else { known.iter().sum::<f64>() / known.len() as f64 };
    let top = known.iter().cloned().fold(avg, f64::max);
    // The floor keeps a line that looked slow once in use, so its real speed can still show.
    // The power gives slow lines a little more than their share: a quick line is full with fewer
    // connections, while a slow one that gets only one or two is never used to the end.
    let w = |s: f64| (if s > 0.0 { s.max(top * 0.05) } else { avg }).powf(0.7);
    (0..cands.len()).min_by(|&a, &b| {
        let s = |i: usize| (cands[i].1 + 1.0) / w(cands[i].0);
        s(a).total_cmp(&s(b)).then(w(cands[b].0).total_cmp(&w(cands[a].0)))
    })
}

impl Core {
    pub fn new(cfg: Config) -> Arc<Self> {
        Self::with(cfg, Default::default())
    }
    pub fn with(cfg: Config, usage: crate::usage::Usage) -> Arc<Self> {
        Arc::new(Self {
            cfg: Mutex::new(cfg),
            lines: RwLock::default(),
            conns: Mutex::default(),
            next: AtomicU64::new(1),
            home: Mutex::default(),
            testing: AtomicBool::new(false),
            usage,
            work: AtomicU32::new(0),
            seen: Mutex::default(),
            test_sites: Mutex::default(),
            shared: Mutex::default(),
            tested: Mutex::default(),
        })
    }

    /// Switched on and not past its limit.
    pub fn enabled(&self, l: &Line) -> bool {
        let c = self.cfg.lock().unwrap().lines.get(&l.ad.id).cloned().unwrap_or_default();
        c.enabled.unwrap_or(!l.ad.virt) && !self.full(&l.ad.id, &c)
    }
    pub fn capped(&self, id: &str) -> bool {
        self.cfg.lock().unwrap().lines.get(id).is_some_and(|c| c.cap_gb > 0.0)
    }
    /// Has the network carried all it may this month?
    pub fn full(&self, id: &str, c: &LineCfg) -> bool {
        c.cap_gb > 0.0 && self.usage.bytes(id, c.cap_day) as f64 >= c.cap_gb * 1e9
    }

    pub fn work(self: &Arc<Self>) -> Working {
        self.work.fetch_add(1, Relaxed);
        Working(self.clone())
    }
    pub fn working(&self) -> bool {
        self.work.load(Relaxed) > 0
    }
    pub fn watched(&self) -> bool {
        self.seen.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(15))
    }

    /// Adds what the adapters carried since the last call and stops those that reached their limit.
    pub fn count_usage(&self, counter: impl Fn(&Adapter) -> Option<u64>) {
        let lines = self.lines.read().unwrap().clone();
        for l in lines {
            let Some(n) = counter(&l.ad) else { continue };
            let c = self.cfg.lock().unwrap().lines.get(&l.ad.id).cloned().unwrap_or_default();
            let was = self.full(&l.ad.id, &c);
            self.usage.count(&l.ad.id, n, c.cap_day);
            if !was && self.full(&l.ad.id, &c) {
                log::info!("{} reached its limit of {} GB for this month", l.ad.name, c.cap_gb);
                self.leave(&l.ad.id);
            }
        }
    }

    /// Speed used for weighting: typed by the user, else learnt, else 0.
    pub fn speed(&self, l: &Line) -> f64 {
        let typed = self.cfg.lock().unwrap().lines.get(&l.ad.id).map(|c| c.mbps).unwrap_or(0.0);
        if typed > 0.0 {
            typed * 125_000.0
        } else {
            l.health.lock().unwrap().learned
        }
    }

    /// Enabled lines that answer, weak ones included.
    pub fn answering(&self) -> Vec<Arc<Line>> {
        let on: Vec<_> = self.lines.read().unwrap().iter().filter(|l| self.enabled(l)).cloned().collect();
        on.into_iter().filter(|l| l.health.lock().unwrap().ok == Some(true)).collect()
    }

    /// Enabled lines that work. If none passes, the next best: better to try than to refuse.
    pub fn usable(&self) -> Vec<Arc<Line>> {
        let answering = self.answering();
        let good: Vec<_> = answering.iter().filter(|l| !l.health.lock().unwrap().weak).cloned().collect();
        match (good.is_empty(), answering.is_empty()) {
            (false, _) => good,
            (_, false) => answering,
            _ => self.lines.read().unwrap().iter().filter(|l| self.enabled(l)).cloned().collect(),
        }
    }

    pub fn conns(&self) -> Vec<Arc<Conn>> {
        // The upgraded handles must outlive the lock: dropping the last one takes it again.
        let g = self.conns.lock().unwrap();
        g.values().filter_map(|w| w.upgrade()).collect()
    }

    pub fn home_line(&self, lines: &[Arc<Line>]) -> Option<Arc<Line>> {
        let want = self.cfg.lock().unwrap().primary.clone();
        if let Some(l) = want.and_then(|p| lines.iter().find(|l| l.ad.id == p)) {
            return Some(l.clone());
        }
        // Only lines with at least half the speed of the quickest one qualify: a slow line that
        // answers a little sooner would make browsing worse, not better.
        let speeds: Vec<f64> = lines.iter().map(|l| self.speed(l)).collect();
        let top = speeds.iter().cloned().fold(0.0, f64::max);
        let fit: Vec<_> = lines.iter().zip(&speeds).filter(|(_, s)| **s == 0.0 || **s >= top * 0.5).map(|(l, _)| l).collect();
        let mut home = self.home.lock().unwrap();
        if let Some(l) = home.as_ref().and_then(|h| fit.iter().find(|l| &l.ad.id == h)) {
            return Some((*l).clone());
        }
        let rtt = |l: &Line| l.health.lock().unwrap().rtt_ms;
        let best = *fit.iter().min_by(|a, b| rtt(a).unwrap_or(9e9).total_cmp(&rtt(b).unwrap_or(9e9)))?;
        // Settled once every line has been checked; before that the first to answer would win.
        if fit.iter().all(|l| rtt(l).is_some()) {
            *home = Some(best.ad.id.clone());
        }
        Some(best.clone())
    }

    /// Picks a line for a new connection and records the connection on it in one step.
    /// `tried` holds the lines that already failed for this connection.
    pub fn open(self: &Arc<Self>, exe: &Arc<str>, dst: SocketAddr, udp: bool, tried: &[String]) -> Option<Arc<Conn>> {
        let lines: Vec<_> = self.usable().into_iter().filter(|l| !tried.contains(&l.ad.id)).collect();
        if lines.is_empty() {
            return None;
        }
        let mode = self.cfg.lock().unwrap().apps.get(&**exe).cloned().unwrap_or(Mode::Auto);
        let speeds: Vec<f64> = lines.iter().map(|l| self.speed(l)).collect();
        let home = self.home_line(&lines)?;
        let answering = self.answering();

        let mut map = self.conns.lock().unwrap();
        let live: Vec<Arc<Conn>> = map.values().filter_map(|w| w.upgrade()).collect();
        let spread = || {
            let c: Vec<_> = lines
                .iter()
                .zip(&speeds)
                .map(|(l, s)| (*s, live.iter().filter(|c| c.line.ad.id == l.ad.id).map(|c| c.load()).sum()))
                .collect();
            lines[choose(&c).unwrap()].clone()
        };
        let steady = matches!(mode, Mode::Auto) && (udp || is_browser(exe));
        let single = matches!(mode, Mode::Single(_));
        let line = match &mode {
            // The user's own choice counts even for a line that is resting because it is weak.
            Mode::Single(id) => answering.iter().find(|l| &l.ad.id == id && !tried.contains(id)).cloned().unwrap_or(home),
            Mode::Spread => spread(),
            Mode::Auto if udp => home,
            Mode::Auto if is_browser(exe) => {
                let site: f64 = live.iter().filter(|c| c.exe == *exe && c.dst.ip() == dst.ip()).map(|c| c.rate()).sum();
                // A web speed test opens all its connections at once, before any of them is heavy.
                if site > HEAVY || self.is_test_site(dst.ip()) {
                    spread()
                } else {
                    home
                }
            }
            Mode::Auto => spread(),
        };
        let patience = match (single, steady) {
            (true, _) => Duration::MAX,
            (_, true) => Duration::from_millis(1500),
            _ => {
                let rtt = line.health.lock().unwrap().rtt_ms.unwrap_or(100.0);
                Duration::from_millis((rtt * 3.0).clamp(250.0, 1000.0) as u64)
            }
        };
        let id = self.next.fetch_add(1, Relaxed);
        let conn = Arc::new(Conn {
            id,
            patience,
            line,
            exe: exe.clone(),
            dst,
            udp,
            born: Instant::now(),
            bytes: Counters::default(),
            moved: CancellationToken::new(),
            rate: AtomicU64::new(0),
            last: AtomicU64::new(0),
            core: self.clone(),
        });
        map.insert(id, Arc::downgrade(&conn));
        drop(map);
        drop(live);
        Some(conn)
    }

    /// Takes note of the addresses behind a name when it belongs to a web speed test.
    pub fn note_site(&self, name: &str, ips: &[Ipv4Addr]) {
        let mut m = self.test_sites.lock().unwrap();
        let now = Instant::now();
        if name == "fast.com" {
            m.insert(Ipv4Addr::UNSPECIFIED.into(), now); // its files come from the film servers of its owner
        }
        let fast = m.get(&Ipv4Addr::UNSPECIFIED.into()).is_some_and(|t| t.elapsed() < Duration::from_secs(120));
        let test = name.ends_with(".ooklaserver.net")
            || name.split('.').any(|p| p.starts_with("speedtest") && !name.ends_with("speedtest.net"))
            || (fast && name.ends_with(".nflxvideo.net"));
        if test {
            m.retain(|_, t| t.elapsed() < Duration::from_secs(1800));
            m.extend(ips.iter().map(|i| (IpAddr::from(*i), now)));
        }
    }
    fn is_test_site(&self, ip: IpAddr) -> bool {
        self.test_sites.lock().unwrap().get(&ip).is_some_and(|t| t.elapsed() < Duration::from_secs(1800))
    }

    /// A download that began before a line joined keeps all its connections on the others. Closes a
    /// fair part of them, so the program opens them again and the new line gets its share. Only for
    /// programs known to take that well, or set to use all networks by the user.
    pub fn share_out(&self) {
        let lines = self.usable();
        if lines.len() < 2 || !lines.iter().all(|l| l.health.lock().unwrap().looked) {
            return;
        }
        let apps = self.cfg.lock().unwrap().apps.clone();
        let mut busy: HashMap<Arc<str>, Vec<Arc<Conn>>> = HashMap::new();
        for c in self.conns() {
            let fits = match apps.get(&*c.exe).unwrap_or(&Mode::Auto) {
                Mode::Spread => true,
                Mode::Auto => LOADERS.contains(&&*c.exe),
                Mode::Single(_) => false,
            };
            if fits && !c.udp {
                busy.entry(c.exe.clone()).or_default().push(c);
            }
        }
        let speeds: Vec<f64> = lines.iter().map(|l| self.speed(l)).collect();
        for (exe, conns) in busy {
            let on = |l: &Line| conns.iter().filter(|c| c.line.ad.id == l.ad.id).collect::<Vec<_>>();
            let pulling = conns.iter().filter(|c| c.rate() > 8_000.0).count();
            let lately = self.shared.lock().unwrap().get(&exe).is_some_and(|t| t.elapsed() < Duration::from_secs(60));
            if pulling < 4 || lately {
                continue;
            }
            let mut fair = vec![0usize; lines.len()];
            for _ in 0..pulling {
                let c: Vec<_> = speeds.iter().zip(&fair).map(|(s, n)| (*s, *n as f64)).collect();
                fair[choose(&c).unwrap()] += 1;
            }
            let Some(new) = (0..lines.len()).find(|i| fair[*i] > 0 && on(&lines[*i]).is_empty()) else { continue };
            let over = |i: usize| on(&lines[i]).iter().filter(|c| c.rate() > 8_000.0).count().saturating_sub(fair[i]);
            let Some(from) = (0..lines.len()).max_by_key(|i| over(*i)).filter(|i| over(*i) > 0) else { continue };
            let mut give: Vec<_> = on(&lines[from]).into_iter().filter(|c| c.rate() > 8_000.0).collect();
            give.sort_by_key(|c| c.rate() as u64);
            give.truncate(fair[new].min(over(from)));
            log::info!("{} joins the download of {exe}: {} connections open again", lines[new].ad.name, give.len());
            give.iter().for_each(|c| c.moved.cancel());
            self.shared.lock().unwrap().insert(exe, Instant::now());
        }
    }

    /// Remembers which lines a program uses and moves what it has open now. A connection can't
    /// change lines, so it is closed and the program opens it again, on the right one.
    pub fn set_mode(&self, exe: &str, mode: Mode) {
        let before = {
            let mut cfg = self.cfg.lock().unwrap();
            let before = match &mode {
                Mode::Auto => cfg.apps.remove(exe),
                m => cfg.apps.insert(exe.into(), m.clone()),
            };
            before.unwrap_or(Mode::Auto)
        };
        let stays = |c: &Conn| match &mode {
            _ if before == mode => true,
            Mode::Single(id) => c.line.ad.id == *id,
            _ => !matches!(before, Mode::Single(_)),
        };
        if matches!(&mode, Mode::Single(id) if !self.answering().iter().any(|l| l.ad.id == *id)) {
            return; // nowhere to move to yet
        }
        for c in self.conns().iter().filter(|c| &*c.exe == exe && !stays(c)) {
            c.moved.cancel();
        }
    }

    /// Records a connection on a given line (used by the speed test).
    pub fn open_on(self: &Arc<Self>, line: &Arc<Line>, exe: &str, dst: SocketAddr) -> Arc<Conn> {
        let id = self.next.fetch_add(1, Relaxed);
        let conn = Arc::new(Conn {
            id,
            patience: Duration::MAX,
            line: line.clone(),
            exe: exe.into(),
            dst,
            udp: false,
            born: Instant::now(),
            bytes: Counters::default(),
            moved: CancellationToken::new(),
            rate: AtomicU64::new(0),
            last: AtomicU64::new(0),
            core: self.clone(),
        });
        self.conns.lock().unwrap().insert(id, Arc::downgrade(&conn));
        conn
    }

    /// Brings the list of lines up to date with the adapters present now.
    pub fn update_lines(&self, found: Vec<Adapter>) {
        let mut lines = self.lines.write().unwrap();
        let mut next = Vec::new();
        for ad in found {
            match lines.iter().find(|l| l.ad.id == ad.id) {
                Some(old) if old.ad == ad => next.push(old.clone()),
                old => {
                    log::info!("line up: {} [{}] {} if#{}", ad.name, ad.desc, ad.ip, ad.index);
                    let here = net_of(&ad);
                    let same = |c: &&LineCfg| c.net.is_empty() || c.net == here;
                    let learned = self.cfg.lock().unwrap().lines.get(&ad.id).filter(same).map(|c| c.learned).unwrap_or(0.0);
                    let bytes = old.map(|o| o.bytes.clone()).unwrap_or_default();
                    let last = (bytes.rx.load(Relaxed), bytes.tx.load(Relaxed));
                    next.push(Arc::new(Line {
                        ad,
                        bytes,
                        health: Mutex::new(Health { learned, last, ..Default::default() }),
                        gone: CancellationToken::new(),
                        poke: Default::default(),
                    }));
                }
            }
        }
        for old in lines.iter() {
            if !next.iter().any(|n| Arc::ptr_eq(n, old)) {
                log::info!("line gone or changed: {}", old.ad.name);
                old.gone.cancel();
            }
        }
        *lines = next;
    }

    /// Called every `dt`: turns byte counters into speeds and learns what each line can do.
    pub fn sample(&self, dt: Duration) {
        let secs = dt.as_secs_f64();
        let conns = self.conns();
        for c in &conns {
            let now = c.bytes.rx.load(Relaxed) + c.bytes.tx.load(Relaxed);
            let was = c.last.swap(now, Relaxed);
            let r = (now - was) as f64 / secs;
            c.rate.store((c.rate() * 0.5 + r * 0.5) as u64, Relaxed);
        }
        for l in self.lines.read().unwrap().iter() {
            let busy = conns.iter().filter(|c| c.line.ad.id == l.ad.id && c.rate() > 8_000.0).count();
            let now = (l.bytes.rx.load(Relaxed), l.bytes.tx.load(Relaxed));
            let mut h = l.health.lock().unwrap();
            let r = ((now.0 - h.last.0) as f64 / secs, (now.1 - h.last.1) as f64 / secs);
            h.last = now;
            // Several connections asked something and nothing at all comes back: look closer.
            let mute = |c: &&Arc<Conn>| {
                let age = c.born.elapsed().as_secs();
                c.line.ad.id == l.ad.id && !c.udp && (3..20).contains(&age) && c.bytes.tx.load(Relaxed) > 0 && c.bytes.rx.load(Relaxed) == 0
            };
            if r.0 == 0.0 && !h.weak && conns.iter().filter(mute).count() >= 2 {
                l.poke.notify_one();
            }
            h.rx_rate = h.rx_rate * 0.6 + r.0 * 0.4;
            if h.rx_rate > 300_000.0 {
                h.proved = Some(Instant::now());
            }
            h.tx_rate = h.tx_rate * 0.6 + r.1 * 0.4;
            if h.rx_rate < 1.0 {
                h.rx_rate = 0.0;
            }
            if h.tx_rate < 1.0 {
                h.tx_rate = 0.0;
            }
            // Only a line under real load shows what it can do. The old figure fades with a
            // half-life of about 11 minutes of such load, so a line that got slower is noticed.
            // With many connections pulling it is clear sooner. A game or a chat is no such load:
            // hours of it must not make a quick line look slow.
            if busy >= 2 {
                if h.rx_rate > (h.learned * 0.05).max(60_000.0) {
                    h.learned *= if busy >= 4 { 0.998 } else { 0.9995 };
                }
                h.learned = h.learned.max(h.rx_rate);
            }
        }
    }

    /// Closes the connections of a line the user switched off, so programs reconnect elsewhere.
    pub fn leave(&self, id: &str) {
        let mut lines = self.lines.write().unwrap();
        if let Some(l) = lines.iter_mut().find(|l| l.ad.id == id) {
            l.gone.cancel();
            let health = l.health.lock().unwrap().clone();
            *l = Arc::new(Line {
                ad: l.ad.clone(),
                bytes: l.bytes.clone(),
                health: Mutex::new(health),
                gone: CancellationToken::new(),
                poke: Default::default(),
            });
        }
    }

    /// Takes over what the speed test measured, also when a line got slower.
    pub fn set_learned(&self, id: &str, v: f64) {
        if let Some(l) = self.lines.read().unwrap().iter().find(|l| l.ad.id == id) {
            l.health.lock().unwrap().learned = v;
        }
    }

    pub fn store_learned(&self) {
        self.keep_learned();
        crate::config::save(&self.cfg.lock().unwrap());
    }
    fn keep_learned(&self) {
        let lines = self.lines.read().unwrap().clone();
        let mut cfg = self.cfg.lock().unwrap();
        for l in lines {
            let v = l.health.lock().unwrap().learned.round();
            if v > 0.0 {
                let c = cfg.lines.entry(l.ad.id.clone()).or_default();
                (c.learned, c.net) = (v, net_of(&l.ad));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spread(speeds: &[f64], n: usize) -> Vec<usize> {
        let mut busy = vec![0; speeds.len()];
        for _ in 0..n {
            let c: Vec<_> = speeds.iter().cloned().zip(busy.iter().map(|b| *b as f64)).collect();
            busy[choose(&c).unwrap()] += 1;
        }
        busy
    }

    #[test]
    fn unknown_speeds_share_equally() {
        assert_eq!(spread(&[0.0, 0.0, 0.0], 12), [4, 4, 4]);
    }
    #[test]
    fn faster_line_gets_more() {
        assert_eq!(spread(&[30e6, 10e6], 12), [8, 4]);
        assert_eq!(spread(&[71e6, 12e6, 6e6], 16), [11, 3, 2]);
    }
    #[test]
    fn a_quiet_helper_connection_does_not_push_the_big_one_away() {
        assert_eq!(choose(&[(9.6e6, 0.5), (4.8e6, 0.0)]), Some(0));
    }
    #[test]
    fn slow_looking_line_is_not_starved() {
        assert!(spread(&[100e6, 1.0], 22)[1] >= 2);
    }

    fn core2() -> Arc<Core> {
        let c = Core::new(Config::default());
        let ad = |id: &str, i| Adapter {
            id: id.into(),
            name: id.into(),
            desc: String::new(),
            kind: "wifi",
            index: i,
            ip: Ipv4Addr::new(10, 0, i as u8, 2),
            dns: vec![],
            virt: false,
        };
        c.update_lines(vec![ad("a", 1), ad("b", 2)]);
        for (l, rtt) in c.lines.read().unwrap().iter().zip([40.0, 10.0]) {
            let mut h = l.health.lock().unwrap();
            h.ok = Some(true);
            h.rtt_ms = Some(rtt);
        }
        c
    }
    #[test]
    fn choosing_one_line_moves_what_is_open() {
        let c = core2();
        let e: Arc<str> = "discord.exe".into();
        let other: Arc<str> = "game.exe".into();
        let open = |e: &Arc<str>| c.open(e, dst(), true, &[]).unwrap();
        let (old, game) = (open(&e), open(&other));
        assert_eq!(old.line.ad.id, "b");
        let set = |m| c.set_mode("discord.exe", m);
        set(Mode::Single("a".into()));
        assert!(old.moved.is_cancelled() && !game.moved.is_cancelled());
        let new = open(&e);
        assert_eq!(new.line.ad.id, "a");
        set(Mode::Single("a".into()));
        assert!(!new.moved.is_cancelled());
        // Weak, but still what the user asked for. Without internet, another line has to do.
        c.lines.read().unwrap()[0].health.lock().unwrap().weak = true;
        assert_eq!(open(&e).line.ad.id, "a");
        c.lines.read().unwrap()[0].health.lock().unwrap().ok = Some(false);
        assert_eq!(open(&e).line.ad.id, "b");
        set(Mode::Auto);
        assert!(new.moved.is_cancelled());
    }
    fn dst() -> SocketAddr {
        "1.2.3.4:443".parse().unwrap()
    }

    #[test]
    fn downloader_spreads_browser_and_games_stay() {
        let c = core2();
        let on = |exe: &str, udp| {
            let e: Arc<str> = exe.into();
            let v: Vec<_> = (0..6).map(|_| c.open(&e, dst(), udp, &[]).unwrap()).collect();
            v.iter().filter(|x| x.line.ad.id == "a").count()
        };
        assert_eq!(on("steam.exe", false), 3);
        assert_eq!(on("chrome.exe", false), 0); // all on "b", the quicker line
        assert_eq!(on("game.exe", true), 0);
        assert!(c.conns().is_empty()); // closed connections are forgotten
    }
    #[test]
    fn a_much_slower_line_never_becomes_primary() {
        let c = core2(); // "b" answers sooner
        let home = || c.home_line(&c.usable()).unwrap().ad.id.clone();
        assert_eq!(home(), "b");
        let learn = |i: usize, v| c.lines.read().unwrap()[i].health.lock().unwrap().learned = v;
        learn(0, 9e6);
        learn(1, 1.5e6);
        assert_eq!(home(), "a");
        learn(1, 6e6);
        assert_eq!(home(), "a"); // no hopping back and forth
    }
    #[test]
    fn heavy_site_lets_the_browser_spread() {
        let c = core2();
        let e: Arc<str> = "chrome.exe".into();
        let a = c.open(&e, dst(), false, &[]).unwrap();
        a.add_rx(20_000_000);
        c.sample(Duration::from_secs(1));
        let b = c.open(&e, dst(), false, &[]).unwrap();
        assert_ne!(a.line.ad.id, b.line.ad.id);
    }
    #[test]
    fn a_web_speed_test_uses_every_line() {
        let c = core2();
        let e: Arc<str> = "chrome.exe".into();
        let used = |c: &Arc<Core>| {
            let v: Vec<_> = (0..6).map(|_| c.open(&e, dst(), false, &[]).unwrap()).collect();
            v.iter().filter(|x| x.line.ad.id == "a").count()
        };
        c.note_site("www.speedtest.net", &[Ipv4Addr::new(1, 2, 3, 4)]);
        c.note_site("x.nflxvideo.net", &[Ipv4Addr::new(1, 2, 3, 4)]); // a film, not a test
        assert_eq!(used(&c), 0);
        c.note_site("speedtest.isp.com.prod.hosts.ooklaserver.net", &[Ipv4Addr::new(1, 2, 3, 4)]);
        assert_eq!(used(&c), 3);
        let c = core2();
        c.note_site("fast.com", &[]);
        c.note_site("x.nflxvideo.net", &[Ipv4Addr::new(1, 2, 3, 4)]);
        assert_eq!(used(&c), 3);
    }
    #[test]
    fn a_new_line_joins_a_running_download() {
        let c = core2();
        let set = |f: fn(&mut Health)| c.lines.read().unwrap().iter().for_each(|l| f(&mut l.health.lock().unwrap()));
        let first = c.lines.read().unwrap()[0].clone();
        let run = |exe: &str| (0..8).map(|_| c.open_on(&first, exe, dst())).collect::<Vec<_>>();
        let (steam, other) = (run("steam.exe"), run("curl.exe"));
        steam.iter().chain(&other).for_each(|x| x.add_rx(1_000_000));
        c.sample(Duration::from_secs(1));
        let moved = |v: &[Arc<Conn>]| v.iter().filter(|x| x.moved.is_cancelled()).count();
        c.share_out();
        assert_eq!(moved(&steam), 0); // not before both lines have shown what they are
        set(|h| h.looked = true);
        c.share_out();
        assert_eq!((moved(&steam), moved(&other)), (4, 0));
        c.share_out();
        assert_eq!(moved(&steam), 4); // and not again and again
    }
    #[test]
    fn a_card_on_another_network_starts_afresh() {
        let c = core2();
        c.set_learned("a", 5e6);
        c.keep_learned();
        let mut ads: Vec<_> = c.lines.read().unwrap().iter().map(|l| l.ad.clone()).collect();
        ads[0].ip = Ipv4Addr::new(172, 20, 10, 2);
        c.update_lines(ads.clone());
        assert_eq!(c.speed(&c.lines.read().unwrap()[0]), 0.0);
        ads[0].ip = Ipv4Addr::new(10, 0, 1, 99);
        c.update_lines(ads);
        assert_eq!(c.speed(&c.lines.read().unwrap()[0]), 5e6);
    }
    #[test]
    fn only_hopeless_lines_are_too_slow() {
        assert!(too_slow(0.0, 1e5) && too_slow(75_000.0, 4.7e6)); // nothing; 0.6 beside 38 Mbit/s
        assert!(!too_slow(75_000.0, 5e5) && !too_slow(7e5, 9e6)); // two slow lines; 6 beside 71
    }
    #[test]
    fn hours_of_gaming_do_not_make_a_line_look_slow() {
        let c = core2();
        let e: Arc<str> = "discord.exe".into();
        let v: Vec<_> = (0..3).map(|_| c.open_on(&c.lines.read().unwrap()[0], &e, dst())).collect();
        c.set_learned("a", 9e6);
        for _ in 0..7200 {
            v.iter().for_each(|x| x.add_rx(10_000));
            c.sample(Duration::from_millis(500));
        }
        let learned = |c: &Core| c.lines.read().unwrap()[0].health.lock().unwrap().learned;
        assert_eq!(learned(&c), 9e6);
        for _ in 0..7200 {
            v.iter().for_each(|x| x.add_rx(400_000)); // a full hour of downloading at a quarter of that
            c.sample(Duration::from_millis(500));
        }
        assert!(learned(&c) < 3e6);
    }
    #[test]
    fn weak_lines_rest_unless_nothing_else_is_left() {
        let c = core2();
        let weak = |i: usize, w| c.lines.read().unwrap()[i].health.lock().unwrap().weak = w;
        weak(1, true);
        assert_eq!(c.usable().iter().map(|l| l.ad.id.as_str()).collect::<Vec<_>>(), ["a"]);
        weak(0, true);
        assert_eq!(c.usable().len(), 2);
    }
    #[test]
    fn failed_and_dead_lines_are_skipped() {
        let c = core2();
        let e: Arc<str> = "steam.exe".into();
        assert_eq!(c.open(&e, dst(), false, &["b".into()]).unwrap().line.ad.id, "a");
        c.lines.read().unwrap()[1].health.lock().unwrap().ok = Some(false);
        assert!((0..4).all(|_| c.open(&e, dst(), false, &[]).unwrap().line.ad.id == "a"));
    }
    #[test]
    fn unplugged_line_closes_its_connections() {
        let c = core2();
        let gone = c.lines.read().unwrap()[0].gone.clone();
        let keep = c.lines.read().unwrap()[1].ad.clone();
        c.update_lines(vec![keep]);
        assert!(gone.is_cancelled());
        assert_eq!(c.usable().len(), 1);
    }
}
