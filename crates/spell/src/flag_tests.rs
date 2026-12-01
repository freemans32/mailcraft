// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The ways hunspell(5) writes flags, and the directives the French dictionaries rely on (#2238).
//! Every dictionary here is made up for the test.

use super::*;

fn marked<'a>(dict: &Dictionary, text: &'a str) -> Vec<&'a str> {
    dict.check_text(text, 100).into_iter().filter_map(|r| text.get(r)).collect()
}

/// French-like: two-character flags, elision prefixes that a suffix's continuation flags allow,
/// accented endings, a word that needs an affix, one that is forbidden, and `.` in `WORDCHARS`.
const LONG_AFF: &str = "SET UTF-8\nFLAG long\nNEEDAFFIX ()\nFORBIDDENWORD {}\nNOSUGGEST --\nWORDCHARS -'.\nICONV 1\nICONV ’ '\n\
PFX L' Y 1\nPFX L' 0 l' [aeéiou]\n\
PFX D' Y 1\nPFX D' 0 d' [aeéiou]\n\
SFX S. Y 2\nSFX S. 0 0/L'D' .\nSFX S. 0 s/D' .\n\
SFX a0 Y 2\nSFX a0 er âmes/L' [^cg]er\nSFX a0 ger geâmes ger\n";
const LONG_DIC: &str = "8\narbre/S.\nécole/S.\naimer/a0\nmanger/a0\nchant/()S.\nhopital/{}\netc.\nzut/--\n";

#[test]
fn long_flags_continuations_and_elisions() {
    let dict = Dictionary::parse(LONG_AFF, LONG_DIC).unwrap();
    for word in ["arbre", "arbres", "l'arbre", "l’arbre", "L'arbre", "d'arbres", "L'école", "écoles", "aimâmes", "mangeâmes", "chants", "etc.", "zut"]
    {
        assert!(dict.is_correct(word), "{word}");
    }
    // `l'` is allowed by the singular's continuation flags only, `d'` by both; `L'` only before a vowel.
    for word in ["l'arbres", "l'chant", "mangeames", "aimeâmes", "arbrz", "l'arbrz"] {
        assert!(!dict.is_correct(word), "{word}");
    }
}

#[test]
fn a_needaffix_stem_and_a_forbidden_word_are_not_words() {
    let dict = Dictionary::parse(LONG_AFF, LONG_DIC).unwrap();
    assert!(!dict.is_correct("chant"));
    assert!(dict.is_correct("chants"));
    assert!(!dict.is_correct("hopital"));
    assert!(!dict.suggest("zat", &[]).iter().any(|w| w == "zut"), "NOSUGGEST");
}

#[test]
fn the_dot_that_ends_a_sentence_is_not_part_of_the_word() {
    let dict = Dictionary::parse(LONG_AFF, LONG_DIC).unwrap();
    assert!(marked(&dict, "École. Arbres, etc. D'arbres.").is_empty());
    assert_eq!(marked(&dict, "Arbre arbrz. Arbres."), ["arbrz"]);
}

#[test]
fn numbered_flags_and_aliases() {
    let aff =
        "SET UTF-8\nFLAG num\nAF 2\nAF 101,7\nAF 7\nSFX 101 Y 1\nSFX 101 0 s .\nPFX 7 Y 1\nPFX 7 0 re .\nCOMPOUNDRULE 1\nCOMPOUNDRULE (7)(101)\n";
    let dic = "3\nfaire/1\ndire/2\nfont/7,101\n";
    let dict = Dictionary::parse(aff, dic).unwrap();
    for word in ["faire", "faires", "refaire", "refaires", "redire", "fonts", "refont"] {
        assert!(dict.is_correct(word), "{word}");
    }
    assert!(!dict.is_correct("dires"));
}

#[test]
fn a_circumfix_comes_with_both_halves() {
    let aff = "SET UTF-8\nFLAG long\nCIRCUMFIX X.\nPFX Ge Y 1\nPFX Ge 0 ge/X. .\nSFX Ab Y 2\nSFX Ab 0 t/X. .\nSFX Ab 0 en .\n";
    let dict = Dictionary::parse(aff, "1\nsag/GeAb\n").unwrap();
    assert!(dict.is_correct("gesagt"));
    assert!(dict.is_correct("sagen"));
    assert!(!dict.is_correct("sagt"));
    assert!(!dict.is_correct("gesag"));
}

#[test]
fn a_set_other_than_utf_8_is_refused_unless_the_caller_decoded_it() {
    let aff = "SET ISO8859-1\n";
    assert!(Dictionary::parse(aff, "1\nété\n").is_err());
    assert!(Dictionary::parse_decoded(aff, "1\nété\n").unwrap().is_correct("été"));
}

#[test]
fn a_one_character_flag_dictionary_reads_as_before() {
    let dict = Dictionary::parse("SET UTF-8\nSFX S Y 1\nSFX S 0 s .\n", "1\ncat/S\n").unwrap();
    assert!(dict.is_correct("cats"));
    assert!(!dict.is_correct("catss"));
}
