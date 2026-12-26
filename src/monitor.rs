// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Background upkeep: adapters coming and going, line checks, speeds, and the speed test.
use crate::{adapters, core::*, http, net};
use http_body_util::BodyExt;
use std::{
    collections::BTreeSet,
    sync::{atomic::Ordering::Relaxed, Arc, Mutex},
    time::{Duration, Instant},
};
use url::Url;

pub fn spawn(core: Arc<Core>) {
    let c = core.clone();
    tokio::spawn(async move {
        let mut t = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            c.sample(t.elapsed());
            t = Instant::now();
        }
    });
    let c = core.clone();
    tokio::spawn(async move {
        let mut watched: Vec<std::sync::Weak<Line>> = vec![];
        loop {
            if let Ok(found) = tokio::task::spawn_blocking(adapters::list).await {
                c.update_lines(found);
            }
            c.count_usage(adapters::carried);
            c.share_out();
            watched.retain(|w| w.strong_count() > 0);
            for l in c.lines.read().unwrap().iter() {
                if !watched.iter().any(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(l))) {
                    watched.push(Arc::downgrade(l));
                    tokio::spawn(check(c.clone(), l.clone()));
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            core.store_learned();
            core.usage.save();
        }
    });
}

const MINUTE: Duration = Duration::from_secs(60);

/// Watches one line until its adapter goes away. Checking costs data, and some people pay for
/// theirs, so it happens only while something uses the lines or the window is open, and samples
/// are taken only when nothing else can tell.
async fn check(core: Arc<Core>, line: Arc<Line>) {
    let mut turn = 0;
    let mut asked: Option<Instant> = None;
    let mut looked: Option<Instant> = None;
    let mut poked = false;
    // A weak line is tried again after 1, 2, 4 ... 30 minutes.
    let mut nap = MINUTE;
    let mut rested = false;
    while !line.gone.is_cancelled() {
        if !core.enabled(&line) || !(core.working() || core.watched()) {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = line.gone.cancelled() => {}
            }
            rested = true;
            continue;
        }
        if std::mem::take(&mut rested) {
            nap = MINUTE;
            poked = looked.is_some_and(|t| t.elapsed() > MINUTE);
        }
        let to = crate::probe_targets();
        let to = to[turn % to.len()];
        turn += 1;
        let t = Instant::now();
        let r = net::tcp(&line, to, Duration::from_secs(4)).await;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let ok = {
            let mut h = line.health.lock().unwrap();
            if r.is_ok() {
                h.fails = 0;
                h.ok = Some(true);
                h.rtt_ms = Some(h.rtt_ms.map_or(ms, |o| o * 0.6 + ms * 0.4));
            } else if h.rx_rate + h.tx_rate < 20_000.0 {
                // A line full of downloads or uploads may miss a check and still be fine.
                h.fails += 1;
                if h.fails >= 3 {
                    if h.ok != Some(false) {
                        log::warn!("{} has no internet", line.ad.name);
                    }
                    h.ok = Some(false);
                }
            }
            h.ok
        };
        drop(r);
        if ok == Some(true) && core.enabled(&line) && asked.is_none_or(|t| t.elapsed() > MINUTE * 60) {
            asked = Some(Instant::now());
            // Two lines with the same outside address are probably one internet line.
            if let Ok(t) = http::text(&core, &line, "https://1.1.1.1/cdn-cgi/trace").await {
                let ip = t.lines().find_map(|l| l.strip_prefix("ip=")).map(str::to_string);
                line.health.lock().unwrap().public_ip = ip;
            }
        }
        // An answer is not enough: a bad Wi-Fi can answer and still let nothing real through.
        let (weak, proved) = {
            let h = line.health.lock().unwrap();
            (h.weak, h.proved.is_some_and(|t| t.elapsed() < MINUTE * 30))
        };
        let counted = matches!(line.ad.kind, "phone" | "mobile") || core.capped(&line.ad.id);
        let due = match looked {
            None => true,
            Some(t) if weak => t.elapsed() > nap,
            Some(t) => !proved && !counted && t.elapsed() > MINUTE * 30,
        };
        if ok == Some(true) && core.working() && (poked || due) {
            looked = Some(Instant::now());
            let (speed, why) = pace(&core, &line).await;
            line.health.lock().unwrap().looked = true;
            if let Some(speed) = speed {
                // The sample is small beside downloads that began meanwhile: what the whole line brings counts.
                let speed = speed.max(line.health.lock().unwrap().rx_rate);
                let top = core.answering().iter().filter(|l| l.ad.id != line.ad.id).map(|l| core.speed(l)).fold(0.0, f64::max);
                let good = !too_slow(speed, top);
                let mut h = line.health.lock().unwrap();
                if good == weak {
                    let say = if good { "is good again" } else { "is too slow to help, resting it" };
                    let why = why.filter(|_| !good).map(|w| format!(" ({w})")).unwrap_or_default();
                    log::info!("{} {say}: {:.1} Mbit/s{why}", line.ad.name, speed / 125_000.0);
                    h.learned = if good { h.learned.max(speed) } else { speed };
                }
                h.weak = !good;
                nap = if good || !weak { MINUTE } else { (nap * 2).min(MINUTE * 30) };
            }
        }
        let wait = if ok == Some(true) { 10 } else { 2 };
        poked = tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait)) => false,
            _ = line.gone.cancelled() => false,
            // Not more than once in a while, however many connections complain.
            _ = line.poke.notified() => looked.is_none_or(|t| t.elapsed() > Duration::from_secs(20)),
        };
    }
}

/// Roughly how much the line brings in, bytes per second, from a small sample. The first part of it
/// is not counted: every connection starts slowly. None when the servers won't say.
/// Several servers, because some providers block one of them. Also says what went wrong, if anything.
async fn pace(core: &Arc<Core>, line: &Arc<Line>) -> (Option<f64>, Option<String>) {
    const WARM: usize = 64 << 10;
    let now = line.health.lock().unwrap().rx_rate;
    if now > 300_000.0 {
        return (Some(now), None);
    }
    let (mut best, mut unsure, mut why) = (None, false, None);
    for url in crate::sample_urls() {
        let start = Instant::now();
        let (mut n, mut warm, mut refused) = (0usize, None, false);
        let end = tokio::time::timeout(Duration::from_secs(8), async {
            let url = Url::parse(&url)?;
            let mut c = http::Client::open(core, line, &url, crate::SELF).await?;
            let r = c.get(&url, None).await?;
            refused = !r.status().is_success();
            let mut b = r.into_body();
            while n < WARM * 4 && !refused {
                let Some(f) = b.frame().await else { break };
                n += f?.data_ref().map_or(0, |d| d.len());
                if warm.is_none() && n >= WARM {
                    warm = Some((n, Instant::now()));
                }
            }
            anyhow::Ok(())
        })
        .await;
        let speed = match warm {
            Some((m, t)) if n > m => (n - m) as f64 / t.elapsed().as_secs_f64().max(0.001),
            _ => n as f64 / start.elapsed().as_secs_f64(),
        };
        if refused {
            unsure = true;
        } else if n >= WARM * 4 {
            return (Some(speed), None);
        } else {
            best = Some(f64::max(best.unwrap_or(0.0), speed));
            why = Some(match end {
                Ok(Err(e)) => format!("{e:#}"),
                Ok(Ok(())) => format!("only {n} bytes came"),
                Err(_) => format!("{n} bytes in 8 seconds"),
            });
        }
    }
    (best.filter(|_| !unsure), why)
}

const TEST_SECS: u64 = 10;
const TEST_STREAMS: usize = 8;

/// Loads every enabled line at once for a few seconds. The speeds it reaches become the weights.
pub async fn speed_test(core: Arc<Core>) {
    if core.testing.swap(true, Relaxed) {
        return;
    }
    let _work = core.work();
    let until = tokio::time::Instant::now() + Duration::from_secs(TEST_SECS);
    let lines = core.answering();
    let urls: Arc<Vec<Url>> = Arc::new(crate::test_urls().iter().filter_map(|u| Url::parse(u).ok()).collect());
    // Servers that turned a line away. A line that they all did has not been tested.
    let shut: Vec<Arc<Mutex<BTreeSet<usize>>>> = lines.iter().map(|_| Arc::default()).collect();
    let mut set = tokio::task::JoinSet::new();
    for (line, shut) in lines.iter().zip(&shut) {
        for i in 0..TEST_STREAMS {
            let (core, line, shut, urls) = (core.clone(), line.clone(), shut.clone(), urls.clone());
            set.spawn(tokio::time::timeout_at(until, async move {
                // The streams of a line are spread over the servers and go on to the next one after trouble.
                let mut next = i;
                loop {
                    let k = next % urls.len();
                    next += 1;
                    if shut.lock().unwrap().contains(&k) {
                        tokio::time::sleep(Duration::from_millis(if shut.lock().unwrap().len() < urls.len() { 10 } else { 1000 })).await;
                        continue;
                    }
                    if let Err(e) = pull(&core, &line, &urls[k]).await {
                        // A line that fails is a result, too. Only the server's own "no" is not.
                        if e.is::<Refused>() && shut.lock().unwrap().insert(k) {
                            log::info!("speed test on {}: {} said no: {e:#}", line.ad.name, urls[k].host_str().unwrap_or(""));
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }));
        }
    }
    let (mut best, mut together) = (vec![0.0f64; lines.len()], 0.0f64);
    while tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let now: Vec<f64> = lines.iter().map(|l| l.health.lock().unwrap().rx_rate).collect();
        together = together.max(now.iter().sum());
        best.iter_mut().zip(&now).for_each(|(b, n)| *b = b.max(*n));
    }
    set.join_all().await;
    let top = best.iter().cloned().fold(0.0, f64::max);
    for ((b, l), shut) in best.iter().zip(&lines).zip(&shut) {
        let asked = shut.lock().unwrap().len() < urls.len();
        if top > 100_000.0 && (asked || *b > 100_000.0) {
            core.set_learned(&l.ad.id, b.max(1000.0));
            l.health.lock().unwrap().weak = too_slow(*b, top);
        }
    }
    let each: Vec<_> = lines.iter().zip(&best).map(|(l, b)| (l.ad.id.clone(), *b)).collect();
    let say: Vec<_> = lines.iter().zip(&best).map(|(l, b)| format!("{} {:.1}", l.ad.name, b / 125_000.0)).collect();
    log::info!("speed test: {}, together {:.1} Mbit/s", say.join(", "), together / 125_000.0);
    *core.tested.lock().unwrap() = Some(Tested { lines: each, together, at: Instant::now() });
    core.testing.store(false, Relaxed);
    core.store_learned();
}

#[derive(Debug)]
struct Refused(u16);
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the server said {}", self.0)
    }
}
impl std::error::Error for Refused {}

async fn pull(core: &Arc<Core>, line: &Arc<Line>, url: &Url) -> anyhow::Result<()> {
    let mut c = http::Client::open(core, line, url, crate::SELF).await?;
    loop {
        let r = c.get(url, None).await?;
        if !r.status().is_success() {
            return Err(Refused(r.status().as_u16()).into());
        }
        let mut b = r.into_body();
        while let Some(f) = b.frame().await {
            f?;
        }
    }
}
