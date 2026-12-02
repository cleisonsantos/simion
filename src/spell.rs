//! Verificação ortográfica offline com o VERO 3.2 (LGPLv3 e Mozilla Public
//! License, conforme o cabeçalho do .aff). Veja assets/spell/README.md.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::OnceLock;

use crate::markdown;
use crate::model::{BlockKind, PageId};

static EMBEDDED: [&str; 2] = [
    include_str!("../assets/spell/pt_BR.aff"),
    include_str!("../assets/spell/pt_BR.dic"),
];

pub(crate) struct Spell {
    dictionary: &'static Dictionary,
}

impl Spell {
    /// Cria um verificador. O dicionário compartilhado é carregado uma vez,
    /// na primeira chamada, inclusive quando há verificadores concorrentes.
    pub(crate) fn new() -> Self {
        static DICTIONARY: OnceLock<Dictionary> = OnceLock::new();
        Self {
            dictionary: DICTIONARY.get_or_init(|| Dictionary::parse(EMBEDDED[0], EMBEDDED[1])),
        }
    }

    pub(crate) fn check(&self, word: &str) -> bool {
        self.dictionary.lookup(word).is_accepted()
    }

    pub(crate) fn suggest(&self, word: &str, limit: usize) -> Vec<String> {
        self.dictionary.suggest(word, limit)
    }
}

const DEBOUNCE: f64 = 0.4;

pub(crate) struct EditorSpell {
    enabled: bool,
    page: Option<PageId>,
    cache: HashMap<u64, CachedBlock>,
    user_words: HashSet<String>,
    ignored_words: HashSet<String>,
}

struct CachedBlock {
    hash: u64,
    changed_at: Option<f64>,
    ranges: Option<Vec<(usize, usize)>>,
}

impl Default for EditorSpell {
    fn default() -> Self {
        Self {
            enabled: true,
            page: None,
            cache: HashMap::new(),
            user_words: HashSet::new(),
            ignored_words: HashSet::new(),
        }
    }
}

impl EditorSpell {
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.cache.clear();
        }
    }

    pub(crate) fn set_page(&mut self, page: Option<PageId>) {
        if self.page != page {
            self.page = page;
            self.cache.clear();
        }
    }

    pub(crate) fn load_user_words(&mut self, value: Option<&str>) {
        self.user_words = value
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect();
        self.invalidate_words();
    }

    pub(crate) fn add_user_word(&mut self, word: &str) {
        if self.user_words.insert(word.to_lowercase()) {
            self.invalidate_words();
        }
    }

    pub(crate) fn user_words_setting(&self) -> String {
        let mut words: Vec<_> = self.user_words.iter().map(String::as_str).collect();
        words.sort_unstable();
        words.join(",")
    }

    pub(crate) fn ignore_word(&mut self, word: &str) {
        if self.ignored_words.insert(word.to_lowercase()) {
            self.invalidate_words();
        }
    }

    fn invalidate_words(&mut self) {
        for entry in self.cache.values_mut() {
            entry.ranges = None;
        }
    }

    pub(crate) fn ranges(
        &mut self,
        id: u64,
        kind: BlockKind,
        text: &str,
        now: f64,
        visible: bool,
    ) -> (&[(usize, usize)], Option<f64>) {
        if !self.enabled {
            return (&[], None);
        }
        if kind == BlockKind::Code || !kind.accepts_text() {
            self.cache.remove(&id);
            return (&[], None);
        }
        if !visible && !self.cache.contains_key(&id) {
            return (&[], None);
        }

        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let hash = hasher.finish();
        let entry = self.cache.entry(id).or_insert(CachedBlock {
            hash,
            changed_at: None,
            ranges: None,
        });
        if entry.hash != hash {
            entry.hash = hash;
            entry.changed_at = Some(now);
            entry.ranges = None;
        }
        if let Some(changed_at) = entry.changed_at {
            let remaining = changed_at + DEBOUNCE - now;
            if remaining > 0.0 {
                return (&[], Some(remaining));
            }
            entry.changed_at = None;
        }
        let ranges = entry
            .ranges
            .get_or_insert_with(|| misspelled_ranges(text, &self.user_words, &self.ignored_words));
        (ranges, None)
    }
}

fn misspelled_ranges(
    text: &str,
    user_words: &HashSet<String>,
    ignored_words: &HashSet<String>,
) -> Vec<(usize, usize)> {
    let ranges = word_ranges(text);
    if ranges.is_empty() {
        return Vec::new();
    }
    let layout = markdown::parse_inline(text);
    let mut excluded = layout
        .pieces
        .iter()
        .filter(|piece| piece.style.link || piece.marker)
        .peekable();
    let offsets: Vec<_> = text
        .char_indices()
        .map(|(byte, _)| byte)
        .chain([text.len()])
        .collect();
    let mut spell = None;
    ranges
        .into_iter()
        .filter(|&(start, end)| {
            let (byte_start, byte_end) = (offsets[start], offsets[end]);
            while excluded
                .peek()
                .is_some_and(|piece| piece.range.end <= byte_start)
            {
                excluded.next();
            }
            let word = &text[byte_start..byte_end];
            end - start > 2
                && !excluded
                    .peek()
                    .is_some_and(|piece| piece.range.start < byte_end)
                && !word.chars().any(char::is_numeric)
                && ((user_words.is_empty() && ignored_words.is_empty()) || {
                    let lower = word.to_lowercase();
                    !user_words.contains(&lower) && !ignored_words.contains(&lower)
                })
                && !spell.get_or_insert_with(Spell::new).check(word)
        })
        .collect()
}

/// Retorna intervalos `[início, fim)` em índices de caracteres Unicode
/// (`char`), como o cursor do egui, para letras, números e conectores internos.
/// Apóstrofos retos/curvos e hífens ASCII ligam dois caracteres alfanuméricos.
/// Links e código passam pela mesma tokenização que o restante do texto.
pub(crate) fn word_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut chars = text.chars().enumerate().peekable();
    while let Some((start, ch)) = chars.next() {
        if !ch.is_alphanumeric() {
            continue;
        }

        let mut end = start + 1;
        while let Some(&(index, next)) = chars.peek() {
            if next.is_alphanumeric() {
                chars.next();
                end = index + 1;
            } else if matches!(next, '\'' | '’' | '-') {
                chars.next();
                if chars
                    .peek()
                    .is_none_or(|&(_, after)| !after.is_alphanumeric())
                {
                    break;
                }
            } else {
                break;
            }
        }
        ranges.push((start, end));
    }
    ranges
}

struct Dictionary {
    words: HashMap<&'static str, String>,
    prefixes: Affixes,
    suffixes: Affixes,
    breaks: Vec<Break>,
    forbidden: char,
    no_suggest: char,
    alphabet: Vec<char>,
    maps: Vec<&'static str>,
    replacements: Vec<(&'static str, &'static str)>,
    max_word_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Match {
    Missing,
    Forbidden,
    NoSuggest,
    Accepted,
}

impl Match {
    fn is_accepted(self) -> bool {
        matches!(self, Self::Accepted | Self::NoSuggest)
    }
}

enum Break {
    Start(&'static str),
    End(&'static str),
}

#[derive(Clone, Copy)]
enum Side {
    Start,
    End,
}

#[derive(Default)]
struct Affixes {
    by_added: HashMap<&'static str, Vec<Rule>>,
    max_added: usize,
}

struct Rule {
    flag: char,
    cross: bool,
    strip: &'static str,
    continuation: &'static str,
    condition: Vec<Atom>,
}

enum Atom {
    Any,
    Literal(char),
    Class { chars: Vec<char>, negated: bool },
}

impl Affixes {
    fn insert(&mut self, added: &'static str, rule: Rule) {
        self.max_added = self.max_added.max(added.len());
        self.by_added.entry(added).or_default().push(rule);
    }

    fn matching<'a, 'w>(
        &'a self,
        word: &'w str,
        side: Side,
    ) -> impl Iterator<Item = (&'a Rule, &'w str)> + 'a
    where
        'w: 'a,
    {
        (0..=self.max_added.min(word.len())).flat_map(move |len| {
            let (added, rest) = match side {
                Side::Start => (word.get(..len), word.get(len..)),
                Side::End => {
                    let split = word.len() - len;
                    (word.get(split..), word.get(..split))
                }
            };
            added
                .zip(rest)
                .and_then(|(added, rest)| self.by_added.get(added).map(|rules| (rest, rules)))
                .into_iter()
                .flat_map(|(rest, rules)| rules.iter().map(move |rule| (rule, rest)))
        })
    }
}

impl Rule {
    fn condition_matches(&self, word: &str, side: Side) -> bool {
        fn matches_chars<'a>(
            atoms: impl Iterator<Item = &'a Atom>,
            mut chars: impl Iterator<Item = char>,
        ) -> bool {
            atoms.into_iter().all(|atom| {
                let Some(ch) = chars.next() else {
                    return false;
                };
                match atom {
                    Atom::Any => true,
                    Atom::Literal(expected) => ch == *expected,
                    Atom::Class { chars, negated } => chars.contains(&ch) != *negated,
                }
            })
        }

        match side {
            Side::Start => matches_chars(self.condition.iter(), word.chars()),
            Side::End => matches_chars(self.condition.iter().rev(), word.chars().rev()),
        }
    }

    fn restore<'a>(&self, rest: &'a str, side: Side, buffer: &'a mut String) -> &'a str {
        if self.strip.is_empty() {
            return rest;
        }
        buffer.clear();
        match side {
            Side::Start => {
                buffer.push_str(self.strip);
                buffer.push_str(rest);
            }
            Side::End => {
                buffer.push_str(rest);
                buffer.push_str(self.strip);
            }
        }
        buffer.as_str()
    }
}

fn parse_condition(condition: &str) -> Vec<Atom> {
    // Um ponto sozinho é a condição incondicional do formato Hunspell.
    if condition == "." {
        return Vec::new();
    }
    let mut chars = condition.chars().peekable();
    let mut atoms = Vec::new();
    while let Some(ch) = chars.next() {
        atoms.push(match ch {
            '.' => Atom::Any,
            '[' => {
                let negated = chars.next_if_eq(&'^').is_some();
                let mut members = Vec::new();
                loop {
                    match chars.next().expect("classe de afixo sem fechamento") {
                        ']' => break,
                        member => members.push(member),
                    }
                }
                Atom::Class {
                    chars: members,
                    negated,
                }
            }
            literal => Atom::Literal(literal),
        });
    }
    atoms
}

impl Dictionary {
    fn parse(aff: &'static str, dic: &'static str) -> Self {
        let mut lines = dic.trim_start_matches('\u{feff}').lines();
        let count = lines.next().unwrap().parse().expect("contagem do .dic");
        let mut dictionary = Self {
            words: HashMap::with_capacity(count),
            prefixes: Affixes::default(),
            suffixes: Affixes::default(),
            breaks: Vec::new(),
            forbidden: '\0',
            no_suggest: '\0',
            alphabet: Vec::new(),
            maps: Vec::new(),
            replacements: Vec::new(),
            max_word_bytes: 0,
        };
        for entry in lines {
            let (word, flags) = entry.split_once('/').unwrap_or((entry, ""));
            dictionary.max_word_bytes = dictionary.max_word_bytes.max(word.len());
            dictionary.words.entry(word).or_default().push_str(flags);
        }
        assert!(dictionary.words.len() <= count);

        let mut active_rules = None;
        for line in aff.trim_start_matches('\u{feff}').lines() {
            let mut fields = line.split_whitespace();
            let Some(directive) = fields.next() else {
                continue;
            };
            match directive {
                "SET" | "FLAG" => assert_eq!(fields.next(), Some("UTF-8")),
                "TRY" => dictionary.alphabet.extend(fields.next().unwrap().chars()),
                "FORBIDDENWORD" => {
                    dictionary.forbidden = fields.next().unwrap().chars().next().unwrap()
                }
                "NOSUGGEST" => {
                    dictionary.no_suggest = fields.next().unwrap().chars().next().unwrap()
                }
                "MAP" => {
                    let map = fields.next().unwrap();
                    if map.parse::<usize>().is_err() {
                        dictionary.maps.push(map);
                    }
                }
                "REP" => {
                    if let (Some(from), Some(to)) = (fields.next(), fields.next()) {
                        dictionary.replacements.push((from, to));
                    }
                }
                "BREAK" => {
                    let pattern = fields.next().unwrap();
                    if let Some(prefix) = pattern.strip_prefix('^') {
                        dictionary.breaks.push(Break::Start(prefix));
                    } else if let Some(suffix) = pattern.strip_suffix('$') {
                        dictionary.breaks.push(Break::End(suffix));
                    } else {
                        assert!(pattern.parse::<usize>().is_ok(), "BREAK não ancorado");
                    }
                }
                "PFX" | "SFX" => {
                    let flag = fields.next().unwrap().chars().next().unwrap();
                    let strip = fields.next().unwrap();
                    let added = fields.next().unwrap();
                    let Some(condition) = fields.next() else {
                        assert!(matches!(strip, "Y" | "N"));
                        assert!(active_rules.is_none());
                        active_rules = Some((
                            directive,
                            flag,
                            strip == "Y",
                            added.parse::<usize>().unwrap(),
                        ));
                        continue;
                    };
                    let (kind, group, cross, remaining) =
                        active_rules.as_mut().expect("grupo PFX/SFX");
                    assert_eq!((*kind, *group), (directive, flag));
                    let (added, continuation) = added.split_once('/').unwrap_or((added, ""));
                    // O único indicador de continuação no VERO é NOSUGGEST.
                    assert!(continuation.chars().all(|ch| ch == dictionary.no_suggest));
                    let affixes = if directive == "PFX" {
                        &mut dictionary.prefixes
                    } else {
                        &mut dictionary.suffixes
                    };
                    affixes.insert(
                        if added == "0" { "" } else { added },
                        Rule {
                            flag,
                            cross: *cross,
                            strip: if strip == "0" { "" } else { strip },
                            continuation,
                            condition: parse_condition(condition),
                        },
                    );
                    *remaining -= 1;
                    if *remaining == 0 {
                        active_rules = None;
                    }
                }
                // WARN é informativo sem FORBIDWARN. Estes três parâmetros
                // ajustam o ranqueamento n-gram do Hunspell.
                "WARN" | "MAXDIFF" | "MAXNGRAMSUGS" | "ONLYMAXDIFF" => {}
                comment if comment.starts_with('#') => {}
                _ => panic!("diretiva de afixo não reconhecida: {directive}"),
            }
        }
        assert!(active_rules.is_none());
        dictionary.alphabet.extend(['-', '\'']);
        dictionary.max_word_bytes += dictionary.prefixes.max_added + dictionary.suffixes.max_added;
        dictionary
    }

    fn lookup(&self, word: &str) -> Match {
        if word.contains('’') {
            return self.lookup(&word.replace('’', "'"));
        }
        self.lookup_with_breaks(word, 9)
    }

    fn lookup_with_breaks(&self, word: &str, remaining_breaks: usize) -> Match {
        if word.is_empty() {
            return Match::Missing;
        }
        let result = self.lookup_case(word);
        if result != Match::Missing || remaining_breaks == 0 || !word.contains('-') {
            return result;
        }
        for rule in &self.breaks {
            let rest = match rule {
                Break::Start(prefix) => word.strip_prefix(prefix),
                Break::End(suffix) => word.strip_suffix(suffix),
            };
            if let Some(rest) = rest {
                let result = self.lookup_with_breaks(rest, remaining_breaks - 1);
                if result.is_accepted() {
                    return result;
                }
            }
        }
        Match::Missing
    }

    fn lookup_case(&self, word: &str) -> Match {
        let exact = self.lookup_form(word);
        if exact != Match::Missing {
            return exact;
        }
        let mut letters = word.chars().filter(|ch| ch.is_alphabetic());
        if !letters.next().is_some_and(char::is_uppercase) {
            return Match::Missing;
        }
        let lower = word.to_lowercase();
        if letters.clone().all(char::is_uppercase) {
            let mut chars = lower.chars();
            let first = chars.next().unwrap();
            let title: String = first.to_uppercase().chain(chars).collect();
            let result = self.lookup_form(&title);
            if result != Match::Missing {
                return result;
            }
        } else if letters.any(char::is_uppercase) {
            return Match::Missing;
        }
        self.lookup_form(&lower)
    }

    fn lookup_form(&self, word: &str) -> Match {
        if word.len() > self.max_word_bytes {
            return Match::Missing;
        }
        if let Some(flags) = self.words.get(word) {
            return self.classify(flags, "");
        }

        let mut stem_buffer = String::new();
        let mut best = Match::Missing;
        for (rule, rest) in self.suffixes.matching(word, Side::End) {
            let stem = rule.restore(rest, Side::End, &mut stem_buffer);
            let result = self.match_stem(stem, None, Some(rule));
            if matches!(result, Match::Accepted | Match::Forbidden) {
                return result;
            }
            if result == Match::NoSuggest {
                best = result;
            }
        }

        let mut prefix_buffer = String::new();
        for (prefix, rest) in self.prefixes.matching(word, Side::Start) {
            let unprefixed = prefix.restore(rest, Side::Start, &mut prefix_buffer);
            let result = self.match_stem(unprefixed, Some(prefix), None);
            if matches!(result, Match::Accepted | Match::Forbidden) {
                return result;
            }
            if result == Match::NoSuggest {
                best = result;
            }
            if !prefix.cross {
                continue;
            }
            for (suffix, rest) in self.suffixes.matching(unprefixed, Side::End) {
                if !suffix.cross {
                    continue;
                }
                let stem = suffix.restore(rest, Side::End, &mut stem_buffer);
                let result = self.match_stem(stem, Some(prefix), Some(suffix));
                if matches!(result, Match::Accepted | Match::Forbidden) {
                    return result;
                }
                if result == Match::NoSuggest {
                    best = result;
                }
            }
        }
        best
    }

    fn match_stem(&self, stem: &str, prefix: Option<&Rule>, suffix: Option<&Rule>) -> Match {
        let Some(flags) = self.words.get(stem) else {
            return Match::Missing;
        };
        if prefix.is_some_and(|rule| {
            !flags.contains(rule.flag) || !rule.condition_matches(stem, Side::Start)
        }) || suffix.is_some_and(|rule| {
            !flags.contains(rule.flag) || !rule.condition_matches(stem, Side::End)
        }) {
            return Match::Missing;
        }
        let continuation = suffix.or(prefix).map_or("", |rule| rule.continuation);
        self.classify(flags, continuation)
    }

    fn classify(&self, flags: &str, continuation: &str) -> Match {
        if flags.contains(self.forbidden) {
            Match::Forbidden
        } else if flags.contains(self.no_suggest) || continuation.contains(self.no_suggest) {
            Match::NoSuggest
        } else {
            Match::Accepted
        }
    }
}

impl Dictionary {
    fn suggest(&self, word: &str, limit: usize) -> Vec<String> {
        if limit == 0
            || word.is_empty()
            || word.len() > self.max_word_bytes + 8
            || self.lookup(word).is_accepted()
        {
            return Vec::new();
        }

        let mut candidates = Vec::new();
        let mut seen_seeds = HashSet::new();
        let mut seeds = Vec::new();
        let original: Vec<char> = word.chars().collect();
        let mut preferred = Vec::new();
        for (index, ch) in word.char_indices() {
            for group in &self.maps {
                if group.contains(ch) {
                    for equivalent in group
                        .chars()
                        .filter(|&other| other != ch && other.is_uppercase() == ch.is_uppercase())
                    {
                        let mut candidate = word.to_owned();
                        candidate.replace_range(
                            index..index + ch.len_utf8(),
                            equivalent.encode_utf8(&mut [0; 4]),
                        );
                        preferred.push(candidate);
                    }
                }
            }
        }
        for &(from, to) in &self.replacements {
            for (index, _) in word.match_indices(from) {
                let mut candidate = word.to_owned();
                candidate.replace_range(index..index + from.len(), &to.replace('_', " "));
                preferred.push(candidate);
            }
        }

        let mut offer = |candidate: &str| {
            if !candidates.iter().any(|found| found == candidate)
                && self.lookup(candidate) == Match::Accepted
            {
                candidates.push(candidate.to_owned());
            }
            candidates.len() == limit
        };

        for candidate in &preferred {
            let chars: Vec<_> = candidate.chars().collect();
            if within_edits(&original, &chars, 2) && offer(candidate) {
                return candidates;
            }
            if within_edits(&original, &chars, 1) {
                if seen_seeds.insert(candidate.clone()) {
                    seeds.push(candidate.clone());
                }
            }
        }

        if visit_edits(word, &[], |candidate| {
            if seen_seeds.insert(candidate.to_owned()) {
                seeds.push(candidate.to_owned());
            }
            offer(candidate)
        }) || visit_edits(word, &self.alphabet, &mut offer)
        {
            return candidates;
        }

        for seed in seeds {
            if visit_edits(&seed, &self.alphabet, |candidate| {
                candidate != word && offer(candidate)
            }) {
                return candidates;
            }
        }

        // Busca as trocas duplas que não correspondem às heurísticas do VERO
        // também entre as entradas do .dic. As flexões passam por lookup
        // acima, nas edições guiadas.
        let mut roots = Vec::new();
        let mut chars = Vec::new();
        for (&root, flags) in &self.words {
            if root.len().abs_diff(word.len()) <= 8 && self.classify(flags, "") == Match::Accepted {
                chars.clear();
                chars.extend(root.chars());
                if within_edits(&original, &chars, 2) {
                    roots.push(root);
                }
            }
        }
        roots.sort_unstable();
        for root in roots {
            if offer(root) {
                break;
            }
        }
        candidates
    }
}

/// Visita deleções, transposições e, se o alfabeto foi fornecido,
/// substituições e inserções a uma edição de distância.
fn visit_edits(word: &str, alphabet: &[char], mut visit: impl FnMut(&str) -> bool) -> bool {
    let mut candidate = String::with_capacity(word.len() + 4);
    let mut chars = word.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        let (before, after) = (&word[..start], &word[start + ch.len_utf8()..]);
        candidate.clear();
        candidate.push_str(before);
        candidate.push_str(after);
        if visit(&candidate) {
            return true;
        }

        if let Some(&(_, next)) = chars.peek()
            && ch != next
        {
            candidate.truncate(start);
            candidate.push(next);
            candidate.push(ch);
            candidate.push_str(&after[next.len_utf8()..]);
            if visit(&candidate) {
                return true;
            }
        }
        for &replacement in alphabet {
            candidate.truncate(start);
            if replacement != ch {
                candidate.push(replacement);
                candidate.push_str(after);
                if visit(&candidate) {
                    return true;
                }
                candidate.truncate(start);
            }
            candidate.push(replacement);
            candidate.push_str(&word[start..]);
            if visit(&candidate) {
                return true;
            }
        }
    }
    candidate.clear();
    candidate.push_str(word);
    for &added in alphabet {
        candidate.truncate(word.len());
        candidate.push(added);
        if visit(&candidate) {
            return true;
        }
    }
    false
}

fn within_edits(mut left: &[char], mut right: &[char], remaining: usize) -> bool {
    while let ([a, tail_a @ ..], [b, tail_b @ ..]) = (left, right) {
        if a != b {
            break;
        }
        left = tail_a;
        right = tail_b;
    }
    if left.is_empty() || right.is_empty() {
        return left.len() + right.len() <= remaining;
    }
    if remaining == 0 || left.len().abs_diff(right.len()) > remaining {
        return false;
    }
    let remaining = remaining - 1;
    within_edits(&left[1..], &right[1..], remaining)
        || within_edits(&left[1..], right, remaining)
        || within_edits(left, &right[1..], remaining)
        || (left.len() >= 2
            && right.len() >= 2
            && left[0] == right[1]
            && left[1] == right[0]
            && within_edits(&left[2..], &right[2..], remaining))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    // Texto original em português brasileiro, com verbos no presente, passado,
    // futuro, subjuntivo e gerúndio, além de plurais e diminutivos.
    const CORPUS: &str = "
        Ao amanhecer, encontramos a biblioteca aberta. Enquanto caminhávamos pela praça,
        as crianças brincavam perto da fonte e dois vendedores organizavam suas bancas.
        Uma senhora comprou flores amarelas, pagou em dinheiro e guardou o troco no bolso.
        O padeiro acendeu o forno, preparou a massa e assou pães frescos para o café.
        Na esquina, um ônibus parou diante da farmácia. Alguns passageiros desceram apressados,
        outros permaneceram sentados, observando o movimento através das janelas.
        Quando a chuva começou, recolhemos cadeiras, fechamos guarda-sóis e corremos para
        uma varanda coberta. Lá encontramos vizinhos que conversavam sobre mudanças no bairro.
        Contaram que a prefeitura reformaria a ponte, ampliaria a escola e plantaria árvores
        nas calçadas. Esperávamos que as obras terminassem antes das férias, pois muita gente
        atravessava aquele trecho diariamente. Se os engenheiros resolvessem o problema de
        drenagem, evitaríamos enchentes durante o verão. A arquiteta mostrou desenhos,
        explicou etapas e respondeu perguntas difíceis com bastante paciência.
        Depois que as nuvens passaram, saímos procurando um lugar tranquilo para almoçar.
        Pedimos feijão, arroz, abóbora, couve e peixe grelhado. Dividimos uma sobremesa
        pequena, bebemos suco de laranja e anotamos o endereço do restaurante. Meu irmão
        preferiu voltar para casa de bicicleta, mas seguimos andando até o mercado municipal.
        Encontramos quitandas cheias de frutas maduras, queijos, castanhas, potes de mel
        e garrafas de azeite. Escolhemos mangas, compramos tomates e experimentamos goiabada.
        Antes de sair, agradecemos aos comerciantes, recebemos recomendações e embrulhamos
        os presentes. No fim da tarde, chegamos ao parque onde os músicos ensaiavam.
        Cantaram canções antigas, tocaram violão e improvisaram melodias alegres.
        As menininhas dançaram, os cachorrinhos latiram e as famílias aplaudiram.
        Amanhã, escreveremos um relato dessa viagem e enviaremos fotografias aos amigos.
        Talvez eles reconheçam o coreto, lembrem da sorveteria e sintam saudade daqueles
        passeios. Se conseguirmos reunir todo mundo, faremos uma festa para celebrar a
        vitória, conhecer o bebê e desejar parabéns aos aniversariantes. É possível que
        apareçam parentes distantes, trazendo notícias, receitas e histórias engraçadas.
        Ninguém precisa chegar cedo, porque começaremos somente depois que todos estiverem
        acomodados. Quem quiser ajudar poderá montar mesas, pendurar bandeirinhas e distribuir
        copos. Na despedida, esperamos que cada visitante leve lembranças bonitas, descanse
        durante o retorno e volte quando puder. Assim continuaremos cultivando amizades,
        descobrindo caminhos e aprendendo a cuidar melhor da cidade.
    ";

    fn tokens(text: &str) -> Vec<String> {
        let chars: Vec<_> = text.chars().collect();
        word_ranges(text)
            .into_iter()
            .map(|(start, end)| chars[start..end].iter().collect())
            .collect()
    }

    #[test]
    fn editor_ranges_skip_links_markers_numbers_short_words_and_code() {
        let mut editor = EditorSpell::default();
        let text =
            "Olá **calculetor** [**homesistem**](https://calculetor.example) 123 abc2 qz abc٣";
        let (ranges, wait) = editor.ranges(1, BlockKind::Paragraph, text, 0.0, true);
        assert_eq!(ranges, &[(6, 16)]);
        assert_eq!(wait, None);
        assert_eq!(
            editor.ranges(1, BlockKind::Code, text, 0.0, true),
            (&[][..], None)
        );
        assert!(!editor.cache.contains_key(&1));
    }

    #[test]
    fn editor_cache_reuses_ranges_and_debounces_each_block_independently() {
        let mut editor = EditorSpell::default();
        let kind = BlockKind::Paragraph;
        let first = editor.ranges(1, kind, "parabens", 0.0, true).0;
        assert_eq!(first, &[(0, 8)]);
        let first = first.as_ptr();
        assert_eq!(
            editor.ranges(1, kind, "parabens", 0.1, true).0.as_ptr(),
            first
        );
        assert_eq!(
            editor.ranges(2, kind, "parabéns", 0.1, true),
            (&[][..], None)
        );
        assert!(editor.ranges(1, kind, "parabéns", 1.0, true).1.is_some());
        assert!(
            editor
                .ranges(1, kind, "Olá parabens", 1.3, false)
                .1
                .is_some()
        );
        assert_eq!(editor.cache[&1].changed_at, Some(1.3));
        assert_eq!(
            editor.ranges(2, kind, "parabéns", 1.5, true),
            (&[][..], None)
        );
        assert!(
            editor
                .ranges(1, kind, "Olá parabens", 1.69, true)
                .0
                .is_empty()
        );
        assert_eq!(
            editor.ranges(1, kind, "Olá parabens", 1.71, false),
            (&[(4, 12)][..], None)
        );
        assert!(editor.ranges(1, kind, "parabens", 2.0, true).0.is_empty());
        assert_eq!(
            editor.ranges(1, kind, "parabens", 2.41, true),
            (&[(0, 8)][..], None)
        );
        editor.set_page(Some(1));
        assert!(editor.cache.is_empty());
    }

    #[test]
    fn editor_user_words_round_trip_and_ignored_words_stay_in_session() {
        let kind = BlockKind::Paragraph;
        let mut editor = EditorSpell::default();
        editor.load_user_words(Some(" calculetor,,PARABENS, parAbens "));
        assert_eq!(editor.user_words_setting(), "calculetor,parabens");
        let text = "CALCULETOR parabens homesistem";
        assert_eq!(editor.ranges(1, kind, text, 0.0, true).0, &[(20, 30)]);
        editor.ignore_word("HOMESISTEM");
        assert!(editor.ranges(1, kind, text, 0.0, true).0.is_empty());
        editor.set_page(Some(4));
        editor.set_enabled(false);
        assert_eq!(editor.ranges(1, kind, text, 0.0, true), (&[][..], None));
        assert!(editor.cache.is_empty());
        editor.set_enabled(true);
        assert!(editor.ranges(1, kind, text, 0.0, true).0.is_empty());

        let mut next_session = EditorSpell::default();
        next_session.load_user_words(Some(&editor.user_words_setting()));
        assert_eq!(next_session.ranges(1, kind, text, 0.0, true).0, &[(20, 30)]);
        next_session.add_user_word("homesistem");
        assert!(next_session.ranges(1, kind, text, 0.0, true).0.is_empty());
        assert_eq!(
            next_session.user_words_setting(),
            "calculetor,homesistem,parabens"
        );
    }

    #[test]
    fn checks_real_brazilian_portuguese() {
        let spell = Spell::new();
        let unique: HashSet<_> = tokens(CORPUS).into_iter().collect();
        assert!(unique.len() >= 200, "{} palavras distintas", unique.len());
        let mut missing: Vec<_> = unique.iter().filter(|word| !spell.check(word)).collect();
        missing.sort_unstable();
        assert!(missing.is_empty(), "palavras recusadas: {missing:?}");
        println!("{} palavras distintas do texto aceitas", unique.len());

        for word in [
            "andando",
            "cantaram",
            "menininhas",
            "vitória",
            "é",
            "bebê",
            "BEBÊ",
            "Vitória",
            "CAIXA-D'ÁGUA",
            "caixa-d’água",
            "olho-d'água",
            "bem-vindas",
            "ex-colega",
            "projetos-piloto",
            "reorganizávamos",
        ] {
            assert!(spell.check(word), "{word}");
        }
    }

    #[test]
    fn rejects_typos_and_forbidden_forms() {
        let spell = Spell::new();
        for word in [
            "calculetor",
            "homesistem",
            "parabens",
            "axo",
            "menas",
            "ar-condicionados",
            "ex-homesistem",
            "homesistem-piloto",
            "homesistemando",
            "andarndo",
            "VITóRIA",
            "",
        ] {
            assert!(!spell.check(word), "{word}");
        }
    }

    #[test]
    fn applies_flags_conditions_and_cross_product() {
        let dictionary = Dictionary::parse(
            "SET UTF-8\nFLAG UTF-8\nFORBIDDENWORD !\nNOSUGGEST ?\n\
             PFX R Y 1\nPFX R 0 re [^r]\n\
             SFX S Y 1\nSFX S o as [^ã]o\n\
             SFX X N 2\nSFX X 0 z/? .\nSFX X a 0 a",
            "5\ngato/RSX\nraio/RS\npão/S\nlata/RX\nzebra/!",
        );
        for word in ["gato", "gatas", "regato", "regatas", "lat", "raias"] {
            assert_eq!(dictionary.lookup(word), Match::Accepted, "{word}");
        }
        for word in ["reraio", "pãas", "regatoz", "relat", "gat", "latz"] {
            assert!(!dictionary.lookup(word).is_accepted(), "{word}");
        }
        assert!(dictionary.lookup("gatoz") == Match::NoSuggest);
        assert!(dictionary.lookup("zebra") == Match::Forbidden);
    }

    #[test]
    fn ranges_use_char_offsets_and_keep_internal_connectors() {
        assert_eq!(word_ranges("é, ab-ç! 'ó'"), vec![(0, 1), (3, 7), (10, 11)]);
        assert_eq!(
            tokens(
                "Olá, 2026!
https://exemplo.com.br/a-b?x=42
```rust
let n = foo_bar(2);
```
«d’água», caixa-d'água e x--y."
            ),
            [
                "Olá",
                "2026",
                "https",
                "exemplo",
                "com",
                "br",
                "a-b",
                "x",
                "42",
                "rust",
                "let",
                "n",
                "foo",
                "bar",
                "2",
                "d’água",
                "caixa-d'água",
                "e",
                "x",
                "y"
            ]
        );
        assert!(word_ranges("— '-' 💬").is_empty());
    }

    #[test]
    fn suggests_accent_transposition_and_inflection() {
        let spell = Spell::new();
        for (typo, expected) in [
            ("parabens", "parabéns"),
            ("axo", "acho"),
            ("vitóira", "vitória"),
            ("menininahz", "menininhas"),
        ] {
            let suggestions = spell.suggest(typo, 8);
            println!("{typo}: {suggestions:?}");
            assert!(
                suggestions.iter().any(|word| word == expected),
                "{typo}: {suggestions:?}"
            );
            assert!(suggestions.len() <= 8);
            assert!(suggestions.iter().all(|word| spell.check(word)));
        }
        assert!(spell.suggest("parabens", 0).is_empty());
        assert!(spell.suggest("parabéns", 8).is_empty());
    }

    #[test]
    fn checks_one_thousand_words_within_debounce_budget() {
        let spell = Spell::new();
        let mut input: Vec<_> = tokens(CORPUS)
            .into_iter()
            .map(|word| (word, true))
            .collect();
        input.extend(
            [
                "calculetor",
                "homesistem",
                "parabens",
                "axo",
                "menininhaz",
                "reorganizavasz",
            ]
            .into_iter()
            .map(|word| (word.to_owned(), false)),
        );
        let start = Instant::now();
        for (word, expected) in input.iter().cycle().take(1_000) {
            assert_eq!(spell.check(std::hint::black_box(word)), *expected, "{word}");
        }
        let elapsed = start.elapsed();
        println!("1.000 verificações: {elapsed:?}");
        assert!(elapsed < Duration::from_millis(200), "{elapsed:?}");
    }
}
