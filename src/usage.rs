// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! How much each network has carried this month, counted from the adapter itself, so everything on
//! it is included. It only counts while Rawafed runs.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Used {
    month: String,
    bytes: u64,
}

#[derive(Default)]
pub struct Usage {
    used: Mutex<BTreeMap<String, Used>>,
    /// The adapter's own counter when last read.
    last: Mutex<HashMap<String, u64>>,
}

/// The month that `days` (since 1970) belongs to when months begin on day `first`.
pub fn month(days: u64, first: u8) -> String {
    let (mut y, mut m, d) = crate::date(days);
    if d < first.clamp(1, 28) as u64 {
        (y, m) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
    }
    format!("{y}-{m:02}")
}

fn today() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() / 86_400
}

impl Usage {
    pub fn load() -> Self {
        let read = std::fs::read(crate::config::dir().join("usage.json")).ok();
        Self { used: Mutex::new(read.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()), last: Mutex::default() }
    }
    pub fn save(&self) {
        let used = self.used.lock().unwrap().clone();
        crate::config::write("usage.json", &used);
    }
    /// `counter` only grows, except that it starts again when the adapter does.
    pub fn count(&self, id: &str, counter: u64, first: u8) {
        self.count_on(today(), id, counter, first);
    }
    fn count_on(&self, day: u64, id: &str, counter: u64, first: u8) {
        let Some(was) = self.last.lock().unwrap().insert(id.into(), counter) else { return };
        let new = if counter >= was { counter - was } else { counter };
        let mut used = self.used.lock().unwrap();
        let u = used.entry(id.into()).or_default();
        let now = month(day, first);
        if u.month != now {
            *u = Used { month: now, bytes: 0 };
        }
        u.bytes += new;
    }
    pub fn bytes(&self, id: &str, first: u8) -> u64 {
        let now = month(today(), first);
        self.used.lock().unwrap().get(id).filter(|u| u.month == now).map_or(0, |u| u.bytes)
    }
    pub fn reset(&self, id: &str) {
        self.used.lock().unwrap().remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn months_begin_on_the_chosen_day() {
        assert_eq!(month(20_812, 1), "2026-12"); // 25 December 2026
        assert_eq!(month(20_812, 25), "2026-12");
        assert_eq!(month(20_812, 26), "2026-11");
        assert_eq!(month(20_819, 5), "2026-12"); // 1 January 2027
        assert_eq!(month(20_819, 0), "2027-01");
    }
    #[test]
    fn counts_through_an_adapter_restart_and_a_new_month() {
        let u = Usage::default();
        let bytes = |u: &Usage| u.used.lock().unwrap()["a"].bytes;
        u.count_on(20_812, "a", 5_000, 1); // what went before Rawafed started is not known to be new
        u.count_on(20_812, "a", 7_000, 1);
        assert_eq!(bytes(&u), 2_000);
        u.count_on(20_812, "a", 300, 1);
        assert_eq!(bytes(&u), 2_300);
        u.count_on(20_819, "a", 1_300, 1);
        assert_eq!(bytes(&u), 1_000);
    }
}
