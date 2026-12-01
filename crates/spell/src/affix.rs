// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! The affix file: the directives this dictionary uses, read from the format described
//! by the hunspell(5) manual page. Unknown directives and malformed lines are skipped.
//! A `SET` other than UTF-8 is an error.

use std::collections::HashMap;

use crate::error::Error;

const MAX_LINE: usize = 4096;
const MAX_RULES: usize = 10_000;
const MAX_CONDITION: usize = 128;
const MAX_REPS: usize = 10_000;
const MAX_ICONV: usize = 1_000;
const MAX_PATTERNS: usize = 1_000;
const MAX_ATOMS: usize = 32;
const MAX_ALIASES: usize = 65_535;
/// Flags written with more than one character (`FLAG long`, `FLAG num`) are given one character
/// each from the supplementary private use planes, so the rest of the reader keeps one `char` a flag.
const PRIVATE_FLAGS: u32 = 0xF0000;
const MAX_PRIVATE_FLAGS: u32 = 0x1_FFFD;

/// How the affix file writes a flag (`FLAG` in hunspell(5)).
#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagMode {
    /// One character a flag: the default, and `FLAG UTF-8`.
    Char,
    /// Two characters a flag (`FLAG long`).
    Long,
    /// Decimal numbers separated by commas (`FLAG num`).
    Num,
}

/// Reads flags as the affix file writes them, each as one `char`.
pub(crate) struct Flags {
    mode: FlagMode,
    names: HashMap<String, char>,
    /// Flag lists named by number (`AF`), already read.
    aliases: Vec<String>,
    /// The first `AF` line, which gives their count, has been read.
    af_counted: bool,
}

impl Flags {
    fn new(mode: FlagMode) -> Self {
        Self { mode, names: HashMap::new(), aliases: Vec::new(), af_counted: false }
    }

    /// One flag written on its own (`PFX <flag> …`, `NOSUGGEST <flag>`), named if new.
    fn one(&mut self, s: &str) -> Option<char> {
        match self.mode {
            FlagMode::Char => one_char(s),
            FlagMode::Long if s.chars().count() == 2 => self.intern(s),
            FlagMode::Num if s.parse::<u16>().is_ok_and(|n| n > 0) => self.intern(s),
            FlagMode::Long | FlagMode::Num => None,
        }
    }

    fn intern(&mut self, token: &str) -> Option<char> {
        if let Some(c) = self.names.get(token) {
            return Some(*c);
        }
        let index = u32::try_from(self.names.len()).ok().filter(|n| *n < MAX_PRIVATE_FLAGS)?;
        // Plane 15 has 65,534 characters (U+FFFFE and U+FFFFF are not ones), then plane 16.
        let code = if index < 0xFFFE { PRIVATE_FLAGS.saturating_add(index) } else { 0x10_0000u32.saturating_add(index.saturating_sub(0xFFFE)) };
        let c = char::from_u32(code)?;
        self.names.insert(token.to_string(), c);
        Some(c)
    }

    /// The tokens of a flag list as the mode writes them.
    fn tokens(&self, s: &str) -> Vec<String> {
        match self.mode {
            FlagMode::Char => s.chars().take(256).map(String::from).collect(),
            FlagMode::Long => {
                let chars: Vec<char> = s.chars().take(512).collect();
                chars.as_chunks::<2>().0.iter().map(|pair| pair.iter().collect()).collect()
            }
            FlagMode::Num => s.split(',').take(256).map(|t| t.trim().to_string()).collect(),
        }
    }

    fn alias(&self, s: &str) -> Option<String> {
        if self.aliases.is_empty() || s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(s.parse::<usize>().ok().and_then(|n| self.aliases.get(n.checked_sub(1)?)).cloned().unwrap_or_default())
    }

    /// A flag list in the affix file (`<add>/<flags>`, `AF <flags>`), naming flags it meets.
    fn list(&mut self, s: &str) -> String {
        match self.alias(s) {
            Some(flags) => flags,
            None => self.names_in(s),
        }
    }

    /// A flag list written out, never an alias number: what an `AF` line holds.
    fn names_in(&mut self, s: &str) -> String {
        if self.mode == FlagMode::Char {
            return s.to_string();
        }
        self.tokens(s).iter().filter_map(|token| self.one(token)).collect()
    }

    /// A flag list in the `.dic` file. A flag the affix file never named is dropped: no rule or
    /// directive can mean it.
    pub(crate) fn known(&self, s: &str) -> String {
        if let Some(flags) = self.alias(s) {
            return flags;
        }
        if self.mode == FlagMode::Char {
            return s.to_string();
        }
        self.tokens(s).iter().filter_map(|token| self.names.get(token).copied()).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Prefix,
    Suffix,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Quant {
    One,
    /// Zero or more (`*` in a compound pattern).
    Star,
    /// Zero or one (`?` in a compound pattern).
    Opt,
}

#[derive(Clone, Copy)]
pub(crate) struct Pat {
    pub flag: char,
    pub quant: Quant,
}

#[derive(Clone)]
enum Atom {
    Any,
    Char(char),
    Class { negated: bool, chars: Vec<char> },
}

impl Atom {
    fn matches(&self, c: char) -> bool {
        match self {
            Atom::Any => true,
            Atom::Char(expected) => *expected == c,
            Atom::Class { negated, chars } => {
                let has = chars.contains(&c);
                if *negated { !has } else { has }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Condition {
    atoms: Vec<Atom>,
}

impl Condition {
    pub(crate) fn matches_end(&self, stem: &str) -> bool {
        let n = self.atoms.len();
        if n == 0 || n > MAX_ATOMS {
            return false;
        }
        let mut buf = ['\0'; MAX_ATOMS];
        if !last_chars(stem, n, &mut buf) {
            return false;
        }
        self.matches_buf(&buf[..n])
    }

    pub(crate) fn matches_start(&self, stem: &str) -> bool {
        let n = self.atoms.len();
        if n == 0 || n > MAX_ATOMS {
            return false;
        }
        let mut buf = ['\0'; MAX_ATOMS];
        let mut count = 0usize;
        for c in stem.chars() {
            if count >= n {
                break;
            }
            if let Some(slot) = buf.get_mut(count) {
                *slot = c;
            }
            count = count.saturating_add(1);
        }
        count == n && self.matches_buf(&buf[..n])
    }

    fn matches_buf(&self, chars: &[char]) -> bool {
        if self.atoms.len() != chars.len() {
            return false;
        }
        self.atoms.iter().zip(chars.iter()).all(|(atom, c)| atom.matches(*c))
    }
}

fn last_chars(stem: &str, n: usize, buf: &mut [char]) -> bool {
    let mut count = 0usize;
    for c in stem.chars().rev() {
        if count >= n {
            break;
        }
        let index = n.saturating_sub(count).saturating_sub(1);
        if let Some(slot) = buf.get_mut(index) {
            *slot = c;
        }
        count = count.saturating_add(1);
    }
    count == n
}

#[derive(Clone)]
pub(crate) struct Rule {
    pub flag: char,
    pub cross: bool,
    pub strip: String,
    pub add: String,
    /// Continuation flags (`<add>/<flags>`): affixes the word may take on top of this one.
    pub cont: String,
    pub condition: Condition,
}

pub(crate) struct Affix {
    pub try_chars: Vec<char>,
    pub iconv: Vec<(String, String)>,
    pub nosuggest: Option<char>,
    pub compound_min: usize,
    pub only_in_compound: Option<char>,
    pub patterns: Vec<Vec<Pat>>,
    pub word_chars: Vec<char>,
    pub prefixes: Vec<Rule>,
    pub suffixes: Vec<Rule>,
    pub reps: Vec<(String, String)>,
    /// The word is not one without an affix (`NEEDAFFIX`).
    pub need_affix: Option<char>,
    /// The word is wrong, whatever else would allow it (`FORBIDDENWORD`).
    pub forbidden: Option<char>,
    /// An affix that comes only with a prefix and a suffix together (`CIRCUMFIX`).
    pub circumfix: Option<char>,
    pub flags: Flags,
}

struct Open {
    kind: Kind,
    flag: char,
    cross: bool,
}

pub(crate) fn parse(text: &str) -> Result<Affix, Error> {
    parse_with(text, false)
}

/// `decoded`: the caller has already read the file in the character set its `SET` names.
pub(crate) fn parse_with(text: &str, decoded: bool) -> Result<Affix, Error> {
    let mut aff = Affix {
        try_chars: Vec::new(),
        iconv: Vec::new(),
        nosuggest: None,
        compound_min: 3,
        only_in_compound: None,
        patterns: Vec::new(),
        word_chars: Vec::new(),
        prefixes: Vec::new(),
        suffixes: Vec::new(),
        reps: Vec::new(),
        need_affix: None,
        forbidden: None,
        circumfix: None,
        flags: Flags::new(flag_mode(text)),
    };
    let mut open: Option<Open> = None;
    for raw in text.strip_prefix('\u{feff}').unwrap_or(text).lines() {
        if raw.len() > MAX_LINE {
            continue;
        }
        let line = raw.trim_matches(['\r', '\n']).trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields: [&str; 6] = ["", "", "", "", "", ""];
        let mut n = 0usize;
        for field in line.split_whitespace() {
            if n >= fields.len() {
                break;
            }
            if let Some(slot) = fields.get_mut(n) {
                *slot = field;
            }
            n = n.saturating_add(1);
        }
        let key = fields.first().copied().unwrap_or("").to_ascii_uppercase();
        if key == "SET" {
            let value = fields.get(1).copied().unwrap_or("");
            if !decoded && !value.eq_ignore_ascii_case("UTF-8") && !value.eq_ignore_ascii_case("UTF8") {
                return Err(Error::UnsupportedEncoding);
            }
            continue;
        }
        apply_line(&mut aff, &mut open, &key, &fields, n);
    }
    Ok(aff)
}

/// The `FLAG` directive, read before the rest: every flag in the file is written its way.
fn flag_mode(text: &str) -> FlagMode {
    for line in text.lines().take(100_000) {
        let mut fields = line.split_whitespace();
        if fields.next() != Some("FLAG") {
            continue;
        }
        return match fields.next().map(str::to_ascii_lowercase).as_deref() {
            Some("long") => FlagMode::Long,
            Some("num") => FlagMode::Num,
            _ => FlagMode::Char,
        };
    }
    FlagMode::Char
}

fn first_flag(aff: &mut Affix, fields: &[&str; 6]) -> Option<char> {
    aff.flags.one(fields.get(1).copied().unwrap_or(""))
}

fn apply_line(aff: &mut Affix, open: &mut Option<Open>, key: &str, fields: &[&str; 6], n: usize) {
    match key {
        "AF" => {
            // The first `AF` line gives the count; the others a flag list each, numbered from 1.
            let value = fields.get(1).copied().unwrap_or("");
            if !aff.flags.af_counted {
                aff.flags.af_counted = true;
                if value.bytes().all(|b| b.is_ascii_digit()) {
                    return;
                }
            }
            if n >= 2 && aff.flags.aliases.len() < MAX_ALIASES {
                let list = aff.flags.names_in(value);
                aff.flags.aliases.push(list);
            }
        }
        "NEEDAFFIX" | "PSEUDOROOT" => {
            if aff.need_affix.is_none() {
                aff.need_affix = first_flag(aff, fields);
            }
        }
        "FORBIDDENWORD" => {
            if aff.forbidden.is_none() {
                aff.forbidden = first_flag(aff, fields);
            }
        }
        "CIRCUMFIX" => {
            if aff.circumfix.is_none() {
                aff.circumfix = first_flag(aff, fields);
            }
        }
        "TRY" => {
            if aff.try_chars.is_empty() {
                let raw = fields.get(1).copied().unwrap_or("");
                aff.try_chars = raw.chars().take(256).collect();
            }
        }
        "ICONV" => push_pair(&mut aff.iconv, fields, n, MAX_ICONV, false, false),
        "NOSUGGEST" => {
            if aff.nosuggest.is_none() {
                aff.nosuggest = first_flag(aff, fields);
            }
        }
        "COMPOUNDMIN" => {
            if let Ok(value) = fields.get(1).copied().unwrap_or("").parse::<usize>() {
                aff.compound_min = value.clamp(1, 64);
            }
        }
        "ONLYINCOMPOUND" => {
            if aff.only_in_compound.is_none() {
                aff.only_in_compound = first_flag(aff, fields);
            }
        }
        "COMPOUNDRULE" => push_pattern(aff, fields, n),
        "WORDCHARS" => {
            if aff.word_chars.is_empty() {
                let raw = fields.get(1).copied().unwrap_or("");
                aff.word_chars = raw.chars().take(256).collect();
            }
        }
        "PFX" => push_affix(aff, open, Kind::Prefix, fields, n),
        "SFX" => push_affix(aff, open, Kind::Suffix, fields, n),
        "REP" => push_pair(&mut aff.reps, fields, n, MAX_REPS, true, true),
        _ => {}
    }
}

fn one_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let c = chars.next()?;
    if chars.next().is_some() { None } else { Some(c) }
}

fn push_pair(out: &mut Vec<(String, String)>, fields: &[&str; 6], n: usize, cap: usize, underscore: bool, lower_from: bool) {
    if n < 3 || out.len() >= cap {
        return;
    }
    let from = fields.get(1).copied().unwrap_or("");
    let to = fields.get(2).copied().unwrap_or("");
    if from.is_empty() || from.chars().count() > 64 || to.chars().count() > 64 {
        return;
    }
    let from = if lower_from { crate::fold::to_lower(from) } else { from.to_string() };
    let to = if underscore { to.replace('_', " ") } else { to.to_string() };
    if from.is_empty() {
        return;
    }
    out.push((from, to));
}

fn push_pattern(aff: &mut Affix, fields: &[&str; 6], n: usize) {
    if n < 2 || aff.patterns.len() >= MAX_PATTERNS {
        return;
    }
    let raw = fields.get(1).copied().unwrap_or("");
    if raw.chars().all(|c| c.is_ascii_digit()) {
        return;
    }
    if let Some(pattern) = parse_pattern(raw, &mut aff.flags) {
        aff.patterns.push(pattern);
    }
}

fn parse_pattern(raw: &str, flags: &mut Flags) -> Option<Vec<Pat>> {
    let chars: Vec<char> = raw.chars().take(257).collect();
    let cap = if flags.mode == FlagMode::Char { 64 } else { 256 };
    if chars.is_empty() || chars.len() > cap {
        return None;
    }
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < chars.len() && out.len() < 32 {
        let first = *chars.get(i)?;
        if first == '*' || first == '?' {
            return None;
        }
        i = i.saturating_add(1);
        let flag = if flags.mode == FlagMode::Char {
            first
        } else {
            // A long or numbered flag is written in parentheses: `(aa)(bb)*`, `(12)(7)?`.
            if first != '(' {
                return None;
            }
            let start = i;
            while i < chars.len() && chars.get(i).copied() != Some(')') {
                i = i.saturating_add(1);
            }
            let name: String = chars.get(start..i)?.iter().collect();
            i = i.saturating_add(1);
            flags.one(&name)?
        };
        let quant = match chars.get(i).copied() {
            Some('*') => {
                i = i.saturating_add(1);
                Quant::Star
            }
            Some('?') => {
                i = i.saturating_add(1);
                Quant::Opt
            }
            _ => Quant::One,
        };
        out.push(Pat { flag, quant });
    }
    if out.is_empty() { None } else { Some(out) }
}

fn push_affix(aff: &mut Affix, open: &mut Option<Open>, kind: Kind, fields: &[&str; 6], n: usize) {
    let full = match kind {
        Kind::Prefix => aff.prefixes.len(),
        Kind::Suffix => aff.suffixes.len(),
    };
    if full >= MAX_RULES {
        return;
    }
    let Some(flag) = aff.flags.one(fields.get(1).copied().unwrap_or("")) else { return };
    if n == 4 {
        let cross = fields.get(2).copied().unwrap_or("");
        let count = fields.get(3).copied().unwrap_or("");
        if (cross.eq_ignore_ascii_case("Y") || cross.eq_ignore_ascii_case("N")) && count.chars().all(|c| c.is_ascii_digit()) {
            *open = Some(Open { kind, flag, cross: cross.eq_ignore_ascii_case("Y") });
        }
        return;
    }
    if n < 5 {
        return;
    }
    let Some(group) = open.as_ref() else { return };
    if group.kind != kind || group.flag != flag {
        return;
    }
    let cross = group.cross;
    let strip_raw = fields.get(2).copied().unwrap_or("");
    let (add_raw, cont_raw) = fields.get(3).copied().unwrap_or("").split_once('/').unwrap_or((fields.get(3).copied().unwrap_or(""), ""));
    let cond = fields.get(4).copied().unwrap_or("");
    let add = if add_raw == "0" { "" } else { add_raw };
    let cont = clean_cont(&aff.flags.list(cont_raw));
    // An affix that adds nothing is a rule only for what may follow it (`SFX S. 0 0/L'D' .`).
    if (add.is_empty() && cont.is_empty()) || add_raw.is_empty() || add.chars().count() > 64 || strip_raw.chars().count() > 64 {
        return;
    }
    let Some(condition) = parse_condition(cond) else { return };
    let strip = if strip_raw == "0" { String::new() } else { strip_raw.to_string() };
    let rules = match kind {
        Kind::Prefix => &mut aff.prefixes,
        Kind::Suffix => &mut aff.suffixes,
    };
    rules.push(Rule { flag, cross, strip, add: add.to_string(), cont, condition });
}

fn parse_condition(raw: &str) -> Option<Condition> {
    let chars: Vec<char> = raw.chars().take(MAX_CONDITION.saturating_add(1)).collect();
    if chars.is_empty() || chars.len() > MAX_CONDITION {
        return None;
    }
    let mut i = 0usize;
    let mut atoms = Vec::new();
    while i < chars.len() {
        if atoms.len() >= MAX_ATOMS {
            return None;
        }
        let c = *chars.get(i)?;
        i = i.saturating_add(1);
        let atom = match c {
            '.' => Atom::Any,
            '[' => {
                let negated = chars.get(i).copied() == Some('^');
                if negated {
                    i = i.saturating_add(1);
                }
                let start = i;
                while i < chars.len() && chars.get(i).copied() != Some(']') {
                    i = i.saturating_add(1);
                }
                if chars.get(i).copied() != Some(']') || i <= start {
                    return None;
                }
                let class = chars.get(start..i)?.to_vec();
                i = i.saturating_add(1);
                Atom::Class { negated, chars: class }
            }
            ']' => return None,
            other => Atom::Char(other),
        };
        atoms.push(atom);
    }
    if atoms.is_empty() { None } else { Some(Condition { atoms }) }
}

pub(crate) fn surface_suffix(stem: &str, rule: &Rule) -> Option<String> {
    let lower = crate::fold::to_lower(stem);
    if !rule.condition.matches_end(&lower) {
        return None;
    }
    join_affix(stem, &rule.strip, &rule.add, false)
}

pub(crate) fn surface_prefix(stem: &str, rule: &Rule) -> Option<String> {
    let lower = crate::fold::to_lower(stem);
    if !rule.condition.matches_start(&lower) {
        return None;
    }
    join_affix(stem, &rule.strip, &rule.add, true)
}

pub(crate) fn surface_both(stem: &str, prefix: &Rule, suffix: &Rule) -> Option<String> {
    let lower = crate::fold::to_lower(stem);
    if !prefix.condition.matches_start(&lower) || !suffix.condition.matches_end(&lower) {
        return None;
    }
    let chars: Vec<char> = stem.chars().take(257).collect();
    let ps = prefix.strip.chars().count();
    let ss = suffix.strip.chars().count();
    if chars.len() < ps.saturating_add(ss) || chars.len() > 256 {
        return None;
    }
    let mut out = String::from(&prefix.add);
    let end = chars.len().saturating_sub(ss);
    for c in chars.iter().skip(ps).take(end.saturating_sub(ps)) {
        out.push(*c);
    }
    out.push_str(&suffix.add);
    Some(out)
}

fn join_affix(stem: &str, strip: &str, add: &str, prefix: bool) -> Option<String> {
    let chars: Vec<char> = stem.chars().take(257).collect();
    let n = strip.chars().count();
    if chars.len() < n || chars.len() > 256 {
        return None;
    }
    let mut out = String::new();
    if prefix {
        out.push_str(add);
        for c in chars.iter().skip(n) {
            out.push(*c);
        }
    } else {
        let keep = chars.len().saturating_sub(n);
        for c in chars.iter().take(keep) {
            out.push(*c);
        }
        out.push_str(add);
    }
    Some(out)
}

/// At most 64 distinct continuation flags a rule.
fn clean_cont(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.chars() {
        if out.chars().count() >= 64 {
            break;
        }
        if !out.contains(c) {
            out.push(c);
        }
    }
    out
}
