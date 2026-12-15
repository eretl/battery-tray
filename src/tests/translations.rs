//! Language files: complete, nothing unknown, placeholders kept.

use crate::i18n::{Strings, builtin_files, parse_file};

#[test]
fn english_has_every_key_the_app_uses() {
    let en = parse_file(builtin_files()[0].1);
    let missing: Vec<_> = Strings::KEYS.iter().filter(|k| !en.contains_key(**k)).collect();
    assert!(missing.is_empty(), "en.lang is missing {missing:?} (the UI would show the key name)");
}

#[test]
fn every_language_is_complete_and_has_no_unknown_keys() {
    let mut bad = Vec::new();
    for (code, text) in builtin_files() {
        let file = parse_file(text);
        for k in Strings::KEYS {
            match file.get(*k) {
                None => bad.push(format!("{code}: missing {k} (falls back to English)")),
                Some(v) if v.trim().is_empty() => bad.push(format!("{code}: {k} is empty")),
                _ => {}
            }
        }
        for k in file.keys() {
            if !Strings::KEYS.contains(&k.as_str()) {
                bad.push(format!("{code}: unknown key {k}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn placeholders_match_english() {
    let en = parse_file(builtin_files()[0].1);
    let mut bad = Vec::new();
    for (code, text) in builtin_files() {
        for (k, v) in parse_file(text) {
            let want = en.get(&k).map_or(0, |e| e.matches("{}").count());
            if v.matches("{}").count() != want {
                bad.push(format!("{code}: {k} has {} placeholders, English has {want}", v.matches("{}").count()));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn no_duplicate_keys() {
    for (code, text) in builtin_files() {
        let mut seen = std::collections::HashSet::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if let Some((k, _)) = line.split_once('=') {
                assert!(seen.insert(k.trim()), "{code}: {} appears twice", k.trim());
            }
        }
    }
}
