// SPDX-License-Identifier: GPL-3.0-only
// Rawafed, Copyright (C) 2026 7K, https://github.com/7KwaTY/rawafed (more terms in ADDITIONAL-TERMS.md)
//! The languages of the window and of the tray. Adding one: a file in ui/lang and a word here.
use serde_json::Value;

macro_rules! langs {
    ($($id:literal)*) => { &[$(($id, include_str!(concat!("../ui/lang/", $id, ".json")))),*] };
}
/// In the order of the menu.
pub const ALL: &[(&str, &str)] = langs!("ar" "en" "de" "es" "fr" "id" "it" "pt" "tr" "ru" "fa" "hi" "zh" "ja" "ko");

pub fn file(id: &str) -> Option<&'static str> {
    ALL.iter().find(|l| l.0 == id).map(|l| l.1)
}

/// What the user chose, else the language of Windows, else English.
pub fn current(chosen: Option<&str>) -> &'static str {
    let find = |s: &str| ALL.iter().map(|l| l.0).find(|id| s.split(['-', '_']).next() == Some(id));
    chosen.and_then(find).or_else(|| find(&system())).unwrap_or("en")
}

#[cfg(windows)]
use crate::win::language as system;
#[cfg(not(windows))]
fn system() -> String {
    std::env::var("LANG").unwrap_or_default()
}

/// One text, for the places outside the page.
pub fn text(id: &str, key: &str) -> String {
    let get = |id: &str| serde_json::from_str::<Value>(file(id)?).ok()?[key].as_str().map(str::to_string);
    get(id).or_else(|| get("en")).unwrap_or_default()
}

/// The name of each language in itself, as a JSON object in the order of the menu.
pub fn menu() -> String {
    let all: Vec<String> = ALL.iter().map(|(id, _)| format!("{}:{}", Value::from(*id), Value::from(text(id, "language")))).collect();
    format!("{{{}}}", all.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn places(v: &Value) -> Vec<String> {
        let mut p: Vec<String> = v.as_str().unwrap().split('{').skip(1).map(|x| x[..x.find('}').unwrap()].into()).collect();
        p.sort();
        p
    }

    #[test]
    fn every_language_has_every_text_with_its_places() {
        let en: BTreeMap<String, Value> = serde_json::from_str(file("en").unwrap()).unwrap();
        for (id, f) in ALL {
            let l: BTreeMap<String, Value> = serde_json::from_str(f).unwrap();
            assert!(l.keys().eq(en.keys()), "{id}: a text is missing or extra");
            for (k, v) in &l {
                if k == "running" {
                    assert!(v["other"].is_string(), "{id}: running needs a form for \"other\"");
                    continue;
                }
                assert!(!v.as_str().unwrap().is_empty(), "{id}: {k} is empty");
                assert_eq!(places(v), places(&en[k]), "{id}: {k}");
            }
        }
        assert_eq!(std::fs::read_dir("ui/lang").unwrap().count(), ALL.len(), "a file in ui/lang is not in the list");
    }

    #[test]
    fn picks_a_language() {
        assert_eq!(current(Some("tr")), "tr");
        assert_eq!(current(Some("pt-BR")), "pt");
        assert!(menu().starts_with(r#"{"ar":"العربية","en":"English""#));
        assert_eq!(text("de", "open"), "Fenster öffnen");
    }
}
