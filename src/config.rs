// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! Settings kept between runs, as JSON.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

/// How the connections of one program are placed on the lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "line", rename_all = "lowercase")]
pub enum Mode {
    /// Browsers stay on the primary line until a site gets heavy; everything else is spread.
    Auto,
    /// Always spread over every line.
    Spread,
    /// Always use this one line (its id) while it works.
    Single(String),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LineCfg {
    /// None: the default (on for real adapters, off for VPN/virtual ones).
    pub enabled: Option<bool>,
    /// Speed typed by the user, in Mbps. 0 = learn it.
    pub mbps: f64,
    /// Speed learnt so far, bytes per second.
    pub learned: f64,
    /// The network it was learnt on. The same Wi-Fi card on another network has another speed.
    pub net: String,
    /// Most this network may carry in a month, in GB. 0 = no limit.
    pub cap_gb: f64,
    /// Day of the month on which counting starts again. 0 means the first.
    pub cap_day: u8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Was merging on when the program closed? Then it starts on next time.
    pub running: bool,
    pub primary: Option<String>,
    /// Windows' receive-window setting as it was before the user had it changed here.
    pub window_before: Option<String>,
    /// Language of the window, when the user picked one.
    pub lang: Option<String>,
    /// Design of the window, when the user picked one.
    pub look: Option<String>,
    /// Where link downloads go. None: the Downloads folder.
    pub folder: Option<PathBuf>,
    pub lines: BTreeMap<String, LineCfg>,
    pub apps: BTreeMap<String, Mode>,
}

pub fn dir() -> PathBuf {
    #[cfg(windows)]
    return crate::win::data_dir().unwrap_or_default(); // main stops when there is none
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("RAWAFED_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
        let d = base.unwrap_or_else(std::env::temp_dir).join("Rawafed");
        let _ = std::fs::create_dir_all(&d);
        d
    }
}

pub fn load() -> Config {
    std::fs::read(dir().join("config.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn save(c: &Config) {
    write("config.json", c);
}

/// Writes a small file in one go: after a power cut it holds the old text or the new, never half.
pub fn write(name: &str, v: &impl Serialize) {
    let (p, tmp) = (dir().join(name), dir().join(format!("{name}.tmp")));
    if let Ok(b) = serde_json::to_vec_pretty(v) {
        if std::fs::write(&tmp, b).and_then(|_| std::fs::rename(&tmp, &p)).is_err() {
            log::warn!("could not save {name}");
        }
    }
}

/// Reads the receive-window setting from `netsh int tcp show global`. Labels are translated in
/// other languages, the values are not.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn window_level(text: &str) -> Option<String> {
    let mut rows = text.lines().filter_map(|l| l.rsplit_once(':')).map(|(_, v)| v.trim().to_ascii_lowercase());
    rows.nth(1).filter(|v| matches!(v.as_str(), "disabled" | "highlyrestricted" | "restricted" | "normal" | "experimental"))
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn task_xml(user: &str, exe: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let (user, exe) = (esc(user), esc(exe));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
<Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>5</Priority></Settings>
<Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--quiet</Arguments></Exec></Actions>
</Task>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_the_window_setting_in_any_language() {
        let en = "Querying active state...\r\n\r\nTCP Global Parameters\r\n-----\r\nReceive-Side Scaling State          : disabled \r\nReceive Window Auto-Tuning Level    : disabled \r\nECN Capability : enabled\r\n";
        assert_eq!(window_level(en).as_deref(), Some("disabled"));
        let ar = "معلمات\r\nحالة  : enabled\r\nمستوى : normal\r\n";
        assert_eq!(window_level(ar).as_deref(), Some("normal"));
        assert_eq!(window_level("x : y\r\nz : ???"), None);
        assert_eq!(window_level(""), None);
    }
    #[test]
    fn task_file_is_escaped() {
        let x = task_xml("PC\\a&b", "C:\\Program Files\\Rawafed\\Rawafed.exe");
        assert!(x.contains("PC\\a&amp;b") && x.contains("PT0S") && !x.contains("a&b"));
    }
}
