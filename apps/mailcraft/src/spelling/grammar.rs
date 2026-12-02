// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Grammar from a LanguageTool server running on this computer (#954).
//!
//! Off until the owner turns it on in File › Options › Spelling. The server is `127.0.0.1:8081`,
//! or the address `MAILCRAFT_LANGUAGETOOL` names; only a loopback address is accepted, so nothing
//! of a message leaves the computer for it. The server's
//! grammar findings are marked like misspellings, and its replacements are offered on a
//! right click. The server's own spelling findings are left out: the dictionaries do that.
//!
//! The question is asked on a thread of its own, so typing never waits for it; a server that
//! does not answer is left alone for ten seconds. The built-in US English list is
//! not sent: it has its own suggestions.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use mailcraft_ui_egui::spelling::{EN_US_TAG, HostChecker};

const CONNECT: Duration = Duration::from_millis(300);
/// The first question loads the language into the server, which takes a while.
const ANSWER: Duration = Duration::from_secs(30);
const BACKOFF: Duration = Duration::from_secs(10);
/// What is read from the server at most.
const MAX_REPLY: u64 = 4 << 20;
const MAX_TEXT: usize = 20_000;
const MAX_CACHED: usize = 64;
const MAX_FIXES: usize = 256;
/// Questions on their way at once.
const MAX_PENDING: usize = 2;

const DEFAULT_SERVER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 8081);

/// The server: `MAILCRAFT_LANGUAGETOOL` when it names a loopback address, else the usual one.
pub(crate) fn server() -> SocketAddr {
    let named = std::env::var("MAILCRAFT_LANGUAGETOOL").ok().and_then(|text| text.trim().parse::<SocketAddr>().ok());
    named.filter(|addr| addr.ip().is_loopback()).unwrap_or(DEFAULT_SERVER)
}

/// `inner`'s findings plus the grammar server's. The server is asked on a thread of its own; the
/// window marks what it already knows and checks again when an answer comes (`answers`).
pub(crate) struct GrammarChecker<H> {
    inner: H,
    server: SocketAddr,
    on: AtomicBool,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    asked: HashMap<(String, String), Vec<Found>>,
    /// What the server said about a span, by the text of the span.
    fixes: HashMap<String, Fix>,
    pending: HashSet<(String, String)>,
    answers: u64,
    down_until: Option<Instant>,
}

#[derive(Clone)]
struct Fix {
    fixes: Vec<String>,
    message: String,
}

#[derive(Clone)]
struct Found {
    range: Range<usize>,
    fix: Fix,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl<H> GrammarChecker<H> {
    pub(crate) fn new(inner: H, server: SocketAddr) -> Self {
        Self { inner, server, on: AtomicBool::new(false), state: Arc::default() }
    }

    /// What the server said about `text`, if it has said it; otherwise it is asked, and nothing is waited for.
    fn found(&self, locale: &str, text: &str) -> Vec<Found> {
        let key = (locale.to_owned(), text.to_owned());
        let mut state = lock(&self.state);
        if let Some(found) = state.asked.get(&key) {
            return found.clone();
        }
        let down = state.down_until.is_some_and(|until| Instant::now() < until);
        if down || state.pending.len() >= MAX_PENDING || !state.pending.insert(key.clone()) {
            return Vec::new();
        }
        drop(state);
        let (shared, server) = (Arc::clone(&self.state), self.server);
        let spawned = std::thread::Builder::new().name("grammar".into()).spawn(move || {
            let found = ask(server, language_of(&key.0), &key.1);
            let mut state = lock(&shared);
            state.pending.remove(&key);
            let Some(found) = found else {
                state.down_until = Some(Instant::now() + BACKOFF);
                return;
            };
            state.down_until = None;
            if state.asked.len() >= MAX_CACHED {
                state.asked.clear();
            }
            if state.fixes.len() >= MAX_FIXES {
                state.fixes.clear();
            }
            for one in &found {
                if let Some(span) = key.1.get(one.range.clone()) {
                    state.fixes.insert(span.to_owned(), one.fix.clone());
                }
            }
            state.asked.insert(key, found);
            state.answers = state.answers.wrapping_add(1);
        });
        if spawned.is_err() {
            lock(&self.state).pending.clear();
        }
        Vec::new()
    }
}

impl<H: HostChecker> HostChecker for GrammarChecker<H> {
    fn locales(&self) -> Vec<String> {
        self.inner.locales()
    }

    fn check(&self, locale: &str, text: &str) -> Option<Vec<Range<usize>>> {
        let mut ranges = self.inner.check(locale, text)?;
        if !self.on.load(Ordering::Relaxed) || locale == EN_US_TAG || text.len() > MAX_TEXT || !text.chars().any(char::is_alphabetic) {
            return Some(ranges);
        }
        let spelling = ranges.len();
        for one in self.found(locale, text) {
            if !ranges[..spelling].iter().any(|taken| taken.start < one.range.end && one.range.start < taken.end) {
                ranges.push(one.range);
            }
        }
        Some(ranges)
    }

    fn suggest(&self, locale: &str, word: &str) -> Vec<String> {
        let fix = lock(&self.state).fixes.get(word).cloned();
        fix.map(|fix| fix.fixes).filter(|fixes| !fixes.is_empty()).unwrap_or_else(|| self.inner.suggest(locale, word))
    }

    fn grammar_available(&self) -> bool {
        true
    }

    fn set_grammar(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }

    fn explain(&self, word: &str) -> Option<String> {
        lock(&self.state).fixes.get(word).map(|fix| fix.message.clone()).filter(|message| !message.is_empty())
    }

    fn is_grammar(&self, word: &str) -> bool {
        lock(&self.state).fixes.contains_key(word)
    }

    fn answers(&self) -> u64 {
        lock(&self.state).answers
    }

    fn waiting(&self) -> bool {
        !lock(&self.state).pending.is_empty()
    }
}

/// LanguageTool names French `fr` whatever the country.
fn language_of(locale: &str) -> &str {
    if locale.get(..2).is_some_and(|head| head.eq_ignore_ascii_case("fr")) { "fr" } else { locale }
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// One question to the server. `None` when it cannot be reached or does not make sense.
fn ask(server: SocketAddr, language: &str, text: &str) -> Option<Vec<Found>> {
    let body = format!("language={}&text={}", encode(language), encode(text));
    let mut stream = TcpStream::connect_timeout(&server, CONNECT).ok()?;
    stream.set_read_timeout(Some(ANSWER)).ok()?;
    stream.set_write_timeout(Some(ANSWER)).ok()?;
    // HTTP/1.0: the answer is not chunked and ends when the server closes.
    let head = format!(
        "POST /v2/check HTTP/1.0\r\nHost: {server}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(format!("{head}{body}").as_bytes()).ok()?;
    let mut reply = Vec::new();
    stream.take(MAX_REPLY).read_to_end(&mut reply).ok()?;
    let reply = String::from_utf8(reply).ok()?;
    let (head, json) = reply.split_once("\r\n\r\n")?;
    head.lines().next()?.contains(" 200").then_some(())?;
    parse(json, text)
}

fn parse(json: &str, text: &str) -> Option<Vec<Found>> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut found = Vec::new();
    for item in value.get("matches")?.as_array()? {
        if item.pointer("/rule/issueType").and_then(|kind| kind.as_str()) == Some("misspelling") {
            continue;
        }
        let (Some(offset), Some(length)) = (item.get("offset")?.as_u64(), item.get("length")?.as_u64()) else { continue };
        let (Ok(offset), Ok(length)) = (usize::try_from(offset), usize::try_from(length)) else { continue };
        let Some(start) = byte_at(text, offset) else { continue };
        let Some(end) = byte_at(text, offset.saturating_add(length)) else { continue };
        if start >= end {
            continue;
        }
        let fixes = item
            .get("replacements")
            .and_then(|list| list.as_array())
            .map(|list| list.iter().filter_map(|one| one.get("value")?.as_str()).take(6).map(str::to_owned).collect())
            .unwrap_or_default();
        let message = item.get("message").and_then(|text| text.as_str()).unwrap_or_default().chars().take(300).collect();
        found.push(Found { range: start..end, fix: Fix { fixes, message } });
    }
    Some(found)
}

/// The byte offset of the `units`-th UTF-16 unit of `text`, which is how the server counts.
fn byte_at(text: &str, units: usize) -> Option<usize> {
    let mut seen = 0usize;
    for (at, ch) in text.char_indices() {
        if seen == units {
            return Some(at);
        }
        seen = seen.saturating_add(ch.len_utf16());
        if seen > units {
            return None;
        }
    }
    (seen == units).then_some(text.len())
}

#[cfg(test)]
#[path = "grammar_tests.rs"]
mod grammar_tests;
