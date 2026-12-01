// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Hunspell dictionaries installed on this computer, for Linux and BSD (#2238).
//!
//! The usual folders are listed (`/usr/share/hunspell`, `/usr/share/myspell`, their
//! `/usr/local` twins on BSD, and the same under `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`); a
//! dictionary is read by MailCraft's own reader (`mailcraft-spell`) the first time its language is
//! used, and kept for the session. The files are read only. They are hostile input like any file:
//! sizes are capped, and one that can't be read leaves its language out without a panic.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mailcraft_spell::Dictionary;
use mailcraft_ui_egui::spelling::{HostChecker, MAX_ISSUES};

/// The folders are listed again after this long, so a dictionary installed meanwhile is offered.
const REFRESH: Duration = Duration::from_secs(30);
const MAX_AFF: u64 = 16 * 1024 * 1024;
const MAX_DIC: u64 = 64 * 1024 * 1024;
/// Entries looked at in one folder.
const MAX_ENTRIES: usize = 4_096;

/// Where each installed language's `.aff` and `.dic` are.
type Found = BTreeMap<String, (PathBuf, PathBuf)>;

pub(crate) struct SystemChecker {
    folders: Vec<PathBuf>,
    found: RefCell<Option<(Found, Instant)>>,
    /// Each language read so far; `None` for one whose files couldn't be read.
    loaded: RefCell<HashMap<String, Option<Rc<Dictionary>>>>,
}

impl Default for SystemChecker {
    fn default() -> Self {
        Self::with_folders(folders())
    }
}

impl SystemChecker {
    pub(crate) fn with_folders(folders: Vec<PathBuf>) -> Self {
        Self { folders, found: RefCell::new(None), loaded: RefCell::new(HashMap::new()) }
    }

    fn found(&self) -> Found {
        let Ok(mut cached) = self.found.try_borrow_mut() else { return Found::new() };
        if cached.as_ref().is_none_or(|(_, at)| at.elapsed() >= REFRESH) {
            *cached = Some((scan(&self.folders), Instant::now()));
        }
        cached.as_ref().map(|(found, _)| found.clone()).unwrap_or_default()
    }

    fn dictionary(&self, locale: &str) -> Option<Rc<Dictionary>> {
        if let Some(kept) = self.loaded.try_borrow().ok()?.get(locale) {
            return kept.clone();
        }
        let (aff, dic) = self.found().get(locale).cloned()?;
        let read = load(&aff, &dic).map(Rc::new);
        if let Ok(mut loaded) = self.loaded.try_borrow_mut() {
            loaded.insert(locale.to_owned(), read.clone());
        }
        read
    }
}

impl HostChecker for SystemChecker {
    fn locales(&self) -> Vec<String> {
        self.found().into_keys().collect()
    }

    fn check(&self, locale: &str, text: &str) -> Option<Vec<Range<usize>>> {
        Some(self.dictionary(locale)?.check_text(text, MAX_ISSUES.saturating_add(1)))
    }

    fn suggest(&self, locale: &str, word: &str) -> Vec<String> {
        self.dictionary(locale).map(|dict| dict.suggest(word, &[])).unwrap_or_default()
    }
}

/// The folders dictionaries are installed in, the user's own first.
fn folders() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(home) => roots.push(PathBuf::from(home)),
        None => {
            if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
                roots.push(PathBuf::from(home).join(".local/share"));
            }
        }
    }
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    roots.extend(dirs.split(':').filter(|d| d.starts_with('/')).take(32).map(PathBuf::from));
    for fixed in ["/usr/local/share", "/usr/share"] {
        roots.push(PathBuf::from(fixed));
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        for sub in ["hunspell", "myspell", "myspell/dicts"] {
            let folder = root.join(sub);
            if !out.contains(&folder) {
                out.push(folder);
            }
        }
    }
    out
}

/// The languages in `folders`: the first folder that has one wins.
pub(crate) fn scan(folders: &[PathBuf]) -> Found {
    let mut found = Found::new();
    for folder in folders {
        let Ok(entries) = std::fs::read_dir(folder) else { continue };
        for entry in entries.take(MAX_ENTRIES).flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("aff") {
                continue;
            }
            let Some(tag) = path.file_stem().and_then(|s| s.to_str()).and_then(tag_of) else { continue };
            let dic = path.with_extension("dic");
            if found.contains_key(&tag) || !path.is_file() || !dic.is_file() {
                continue;
            }
            found.insert(tag, (path, dic));
        }
    }
    found
}

/// The language tag of a dictionary's file name: `fr_FR` is `fr-FR`, `de` is `de`. Variants
/// (`en_US-large`, `de_DE_frami`, `ca_ES-valencia`) are left out.
pub(crate) fn tag_of(stem: &str) -> Option<String> {
    let (lang, region) = stem.split_once('_').unwrap_or((stem, ""));
    let lang_ok = (2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase());
    let region_ok = region.is_empty()
        || (region.len() == 2 && region.bytes().all(|b| b.is_ascii_uppercase()))
        || (region.len() == 3 && region.bytes().all(|b| b.is_ascii_digit()));
    if !lang_ok || !region_ok {
        return None;
    }
    Some(if region.is_empty() { lang.to_owned() } else { format!("{lang}-{region}") })
}

/// A file, if it is no larger than `cap`.
fn read_capped(path: &Path, cap: u64) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() > cap {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    (bytes.len() as u64 <= cap).then_some(bytes)
}

/// A dictionary from its two files, in UTF-8 or in the character set its `SET` line names.
pub(crate) fn load(aff: &Path, dic: &Path) -> Option<Dictionary> {
    let aff = read_capped(aff, MAX_AFF)?;
    let dic = read_capped(dic, MAX_DIC)?;
    match set_of(&aff).as_deref() {
        None | Some("utf-8" | "utf8") => Dictionary::parse(std::str::from_utf8(&aff).ok()?, std::str::from_utf8(&dic).ok()?).ok(),
        Some(label) if legacy(label) => {
            let label = label.strip_prefix("microsoft-").unwrap_or(label);
            Dictionary::parse_decoded(&mailcraft_charset::decode(&aff, label), &mailcraft_charset::decode(&dic, label)).ok()
        }
        Some(_) => None,
    }
}

/// The `SET` line of an affix file, in lower case. It is ASCII in every character set it names.
pub(crate) fn set_of(aff: &[u8]) -> Option<String> {
    aff.split(|b| *b == b'\n').take(10_000).find_map(|line| {
        let line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
        let rest = line.strip_prefix(b"SET")?;
        let label = std::str::from_utf8(rest).ok()?.trim();
        (!label.is_empty() && !rest.first().is_some_and(u8::is_ascii_alphanumeric)).then(|| label.to_ascii_lowercase())
    })
}

/// The one-byte sets Hunspell dictionaries still come in, which `mailcraft-charset` reads. Any other
/// (`ISCII-DEVANAGARI`, `TIS620-2533`…) leaves the dictionary out rather than read it wrongly.
fn legacy(label: &str) -> bool {
    ["iso8859-", "iso-8859-", "koi8-", "cp125", "windows-125", "microsoft-cp125"].iter().any(|p| label.starts_with(p))
}

#[cfg(test)]
#[path = "system_tests.rs"]
mod system_tests;
