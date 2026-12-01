// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use std::path::Path;

use mailcraft_ui_egui::spelling::HostChecker;

use super::{SystemChecker, load, scan, set_of, tag_of};

/// A made-up dictionary in the French dictionaries' layout: two-character flags, an elision
/// prefix allowed by a suffix's continuation flags, a word that needs an affix and one forbidden.
const AFF: &str = "SET UTF-8\nFLAG long\nNEEDAFFIX ()\nFORBIDDENWORD {}\nWORDCHARS -'.\n\
PFX L' Y 1\nPFX L' 0 l' .\n\
SFX S. Y 2\nSFX S. 0 0/L' .\nSFX S. 0 s/L' .\n\
SFX a0 Y 1\nSFX a0 ger geâmes ger\n";
const DIC: &str = "4\narbre/S.\nmanger/a0\nchant/()S.\nhopital/{}\n";

fn write(dir: &Path, stem: &str, aff: &[u8], dic: &[u8]) {
    std::fs::write(dir.join(format!("{stem}.aff")), aff).unwrap();
    std::fs::write(dir.join(format!("{stem}.dic")), dic).unwrap();
}

#[test]
fn file_names_become_language_tags_and_variants_are_left_out() {
    assert_eq!(tag_of("fr_FR").as_deref(), Some("fr-FR"));
    assert_eq!(tag_of("de").as_deref(), Some("de"));
    assert_eq!(tag_of("es_419").as_deref(), Some("es-419"));
    for stem in ["en_US-large", "de_DE_frami", "ca_ES-valencia", "FR_fr", "f", "fr_fr", "", "../fr_FR"] {
        assert_eq!(tag_of(stem), None, "{stem}");
    }
}

#[test]
fn an_installed_dictionary_is_offered_and_checks_its_language() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "fr_FR", AFF.as_bytes(), DIC.as_bytes());
    // An .aff without its .dic, and a variant, are not offered.
    std::fs::write(dir.path().join("it_IT.aff"), AFF).unwrap();
    write(dir.path(), "en_US-large", AFF.as_bytes(), DIC.as_bytes());
    let host = SystemChecker::with_folders(vec![dir.path().to_path_buf()]);
    assert_eq!(host.locales(), ["fr-FR"]);

    let text = "L'arbre, l'arbres, arbres. Chant chants mangeâmes hopital arbrz.";
    let marked: Vec<&str> = host.check("fr-FR", text).unwrap().into_iter().map(|r| &text[r]).collect();
    assert_eq!(marked, ["Chant", "hopital", "arbrz"]);
    assert_eq!(host.suggest("fr-FR", "arbrz").first().map(String::as_str), Some("arbre"));
    assert_eq!(host.check("de-DE", "Baum"), None);
}

#[test]
fn the_first_folder_wins() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write(first.path(), "fr_FR", AFF.as_bytes(), DIC.as_bytes());
    write(second.path(), "fr_FR", b"SET UTF-8\n", b"1\nautre\n");
    let found = scan(&[first.path().to_path_buf(), second.path().to_path_buf()]);
    assert_eq!(found.get("fr-FR").map(|(aff, _)| aff.parent().unwrap()), Some(first.path()));
}

#[test]
fn a_latin_1_dictionary_is_read_in_its_set_and_an_unknown_set_is_left_out() {
    assert_eq!(set_of(b"# comment\nSET ISO8859-1\nTRY e\n").as_deref(), Some("iso8859-1"));
    assert_eq!(set_of(b"SETTINGS x\n"), None);
    let dir = tempfile::tempdir().unwrap();
    // `été` in ISO-8859-1.
    write(dir.path(), "fr", b"SET ISO8859-1\n", b"1\n\xE9t\xE9\n");
    let dict = load(&dir.path().join("fr.aff"), &dir.path().join("fr.dic")).unwrap();
    assert!(dict.is_correct("été"));
    write(dir.path(), "hi", b"SET ISCII-DEVANAGARI\n", b"1\nx\n");
    assert!(load(&dir.path().join("hi.aff"), &dir.path().join("hi.dic")).is_none());
    // A UTF-8 dictionary that isn't UTF-8 is left out, not read wrongly.
    write(dir.path(), "es", b"SET UTF-8\n", b"1\n\xE9\n");
    assert!(load(&dir.path().join("es.aff"), &dir.path().join("es.dic")).is_none());
}

#[test]
fn a_dictionary_that_cant_be_read_checks_nothing_and_never_panics() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "nl", &[0xFF, 0xFE, 0x00], &[0xFF; 64]);
    let host = SystemChecker::with_folders(vec![dir.path().to_path_buf(), dir.path().join("missing")]);
    assert_eq!(host.locales(), ["nl"]);
    assert_eq!(host.check("nl", "huis"), None);
    assert!(host.suggest("nl", "huis").is_empty());
}
