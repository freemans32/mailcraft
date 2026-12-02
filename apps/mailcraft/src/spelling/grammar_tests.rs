// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::io::{Read, Write};
use std::net::TcpListener;

use mailcraft_ui_egui::spelling::HostChecker;

use super::{GrammarChecker, byte_at, encode, language_of, parse};

fn on(checker: GrammarChecker<Words>) -> GrammarChecker<Words> {
    checker.set_grammar(true);
    checker
}

struct Words;

impl HostChecker for Words {
    fn locales(&self) -> Vec<String> {
        vec!["fr-FR".into()]
    }
    fn check(&self, _: &str, text: &str) -> Option<Vec<std::ops::Range<usize>>> {
        text.find("trés").map(|at| std::iter::once(at..at + "trés".len()).collect())
    }
    fn suggest(&self, _: &str, word: &str) -> Vec<String> {
        vec![format!("{word}?")]
    }
}

/// Check until the server's answer has come in, as the window does when `answers` changes.
fn settled(checker: &GrammarChecker<Words>, text: &str) -> Vec<std::ops::Range<usize>> {
    let before = checker.answers();
    let first = checker.check("fr-FR", text).unwrap();
    for _ in 0..200 {
        if checker.answers() != before {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let _ = first;
    checker.check("fr-FR", text).unwrap()
}

/// A server that answers every question with `json`, once.
fn serve(json: &'static str) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = write!(stream, "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{json}");
        }
    });
    addr
}

#[test]
fn offsets_count_utf16_units() {
    assert_eq!(byte_at("été 😀 ok", 4), Some("été ".len()));
    assert_eq!(byte_at("été 😀 ok", 6), Some("été 😀".len()));
    assert_eq!(byte_at("ab", 2), Some(2));
    assert_eq!(byte_at("ab", 3), None);
    assert_eq!(byte_at("😀", 1), None, "inside a surrogate pair");
}

#[test]
fn the_servers_spelling_is_left_to_the_dictionaries() {
    let json = r#"{"matches":[
      {"offset":0,"length":3,"replacements":[{"value":"Les"}],"rule":{"issueType":"misspelling"}},
      {"offset":4,"length":8,"message":"Accord","replacements":[{"value":"chats"},{"value":"chat"}],"rule":{"issueType":"grammar"}}]}"#;
    let found = parse(json, "Lez les chat dorment").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].range, 4..12);
    assert_eq!(found[0].fix.fixes, ["chats", "chat"]);
    assert_eq!(found[0].fix.message, "Accord");
    assert!(parse("not json", "x").is_none());
    assert!(parse(r#"{"matches":[{"offset":99,"length":1}]}"#, "abc").unwrap().is_empty());
}

#[test]
fn a_question_to_the_server_never_holds_the_caller() {
    // A server that accepts and never answers: the check comes back at once, with spelling alone.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let checker = on(GrammarChecker::new(Words, silent.local_addr().unwrap()));
    let start = std::time::Instant::now();
    let ranges = checker.check("fr-FR", "Les chat sont trés beaux").unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(ranges.len(), 1);
    assert!(checker.waiting());
}

#[test]
fn grammar_is_added_beside_spelling_and_offers_the_servers_fixes() {
    let json = r#"{"matches":[
      {"offset":0,"length":8,"replacements":[{"value":"Les chats"}],"rule":{"issueType":"grammar"}},
      {"offset":13,"length":4,"replacements":[{"value":"autre"}],"rule":{"issueType":"grammar"}}]}"#;
    let checker = on(GrammarChecker::new(Words, serve(json)));
    let text = "Les chat sont trés beaux";
    let ranges = settled(&checker, text);
    assert!(ranges.contains(&(0..8)), "{ranges:?}");
    assert!(ranges.contains(&text.find("trés").map(|at| at..at + 5).unwrap()));
    assert_eq!(ranges.len(), 2, "the finding on top of a misspelling is dropped: {ranges:?}");
    assert_eq!(checker.suggest("fr-FR", "Les chat"), ["Les chats"]);
    assert_eq!(checker.suggest("fr-FR", "trés"), ["trés?"]);
    assert!(checker.is_grammar("Les chat") && !checker.is_grammar("trés"));
    assert_eq!(checker.explain("Les chat"), None, "this finding came without a message");
    // The same text is not asked twice: the server above answered once and is gone.
    assert_eq!(checker.check("fr-FR", text).unwrap().len(), 2);
}

#[test]
fn a_silent_server_costs_nothing_but_the_grammar() {
    let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let checker = on(GrammarChecker::new(Words, dead));
    let ranges = checker.check("fr-FR", "Un trés bon texte").unwrap();
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0], 3..8);
    for _ in 0..200 {
        if !checker.waiting() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(super::lock(&checker.state).down_until.is_some());
}

#[test]
fn french_is_asked_as_fr_and_text_is_escaped() {
    assert_eq!(language_of("fr-CA"), "fr");
    assert_eq!(language_of("de-DE"), "de-DE");
    assert_eq!(encode("é a&b"), "%C3%A9%20a%26b");
}

#[test]
fn grammar_is_off_until_it_is_turned_on() {
    let checker = GrammarChecker::new(Words, serve(r#"{"matches":[]}"#));
    assert!(checker.grammar_available());
    checker.check("fr-FR", "Les chat trés").unwrap();
    assert!(!checker.waiting(), "nothing is asked while it is off");
    checker.set_grammar(true);
    checker.check("fr-FR", "Les chat trés").unwrap();
    assert!(checker.waiting());
}
