// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::ops::Range;

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use mailcraft_spell::HostChecker;
use serde_json::json;

use crate::{MailApp, Services};

/// A French host with one grammar finding, as the grammar server gives it, and one misspelling.
struct French;

impl HostChecker for French {
    fn locales(&self) -> Vec<String> {
        vec!["fr-FR".to_string()]
    }
    fn check(&self, _: &str, text: &str) -> Option<Vec<Range<usize>>> {
        let mut ranges = Vec::new();
        for word in ["Les chat", "gateaux"] {
            ranges.extend(text.find(word).map(|at| at..at + word.len()));
        }
        Some(ranges)
    }
    fn suggest(&self, _: &str, word: &str) -> Vec<String> {
        if word == "Les chat" { vec!["Les chats".into()] } else { vec!["gâteaux".into()] }
    }
    fn is_grammar(&self, word: &str) -> bool {
        word == "Les chat"
    }
    fn explain(&self, word: &str) -> Option<String> {
        self.is_grammar(word).then(|| "Le déterminant s'accorde avec le nom.".to_string())
    }
}

fn window(body: &str) -> Harness<'static, MailApp> {
    let mut app = MailApp::new(
        mailcraft_engine::Session::at(mailcraft_engine::sample::mailbox(1_791_993_600, 0), 1_791_993_600, 0),
        Services { spelling: Some(Box::new(French)), ..Services::default() },
    );
    app.autosave = false;
    app.ui.spelling_language = "fr-FR".into();
    app.execute("mail.new", json!({})).unwrap();
    app.execute("compose.set", json!({"body": body})).unwrap();
    let mut harness = Harness::builder().with_accessibility_check(false).allow_missing_glyphs().with_size(vec2(1280.0, 860.0)).build_ui_state(
        |ui, app: &mut MailApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    harness.run_steps(6);
    harness
}

fn right_click(h: &mut Harness<'static, MailApp>, pos: egui::Pos2) {
    h.event(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
}

fn body_at(h: &Harness<'static, MailApp>, dx: f32, dy: f32) -> egui::Pos2 {
    let rect = h.state().hit.rect("composeBody", 0).expect("the body is on screen");
    rect.min + vec2(dx, dy)
}

#[test]
fn a_grammar_finding_menu_says_why_and_offers_its_fix_and_no_dictionary() {
    let mut h = window("Les chat dorment. Un gateaux.");
    let at = body_at(&h, 14.0, 9.0);
    right_click(&mut h, at);
    assert!(h.query_by_label_contains("Le déterminant s'accorde").is_some(), "the reason is the first thing");
    assert!(h.query_by_label("Les chats").is_some());
    assert!(h.query_by_label("Ignore This Finding").is_some());
    assert!(h.query_by_label("Add to Dictionary").is_none());
    assert!(h.query_by_label("Ignore All").is_none());
}

#[test]
fn a_misspelling_menu_is_the_one_it_was() {
    let mut h = window("Un gateaux.");
    let at = body_at(&h, 40.0, 9.0);
    right_click(&mut h, at);
    assert!(h.query_by_label("gâteaux").is_some());
    assert!(h.query_by_label("Ignore All").is_some());
    assert!(h.query_by_label("Add to Dictionary").is_some());
    assert!(h.query_by_label_contains("Le déterminant").is_none());
}
