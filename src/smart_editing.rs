//! Local, deterministic cleanup of a dictated transcript before mode processing:
//! filler-word removal, "scratch that", spoken line breaks, numbered lists, a closing
//! full stop, and Bangla punctuation and digits.
//! Everything here is offline rule-based text processing; no model or network.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct SmartEditing {
    /// Drop "um", "uh", "erm" and similar hesitation sounds.
    pub remove_fillers: bool,
    /// "scratch that" deletes the sentence spoken just before it.
    pub scratch_that: bool,
    /// "new line" and "new paragraph" insert line breaks.
    pub spoken_line_breaks: bool,
    /// "number one … number two …" becomes a numbered list.
    pub numbered_lists: bool,
    /// A dictation that stops mid-sentence ends with a full stop ("।" after Bangla).
    pub end_with_period: bool,
    /// A full stop after Bangla text becomes "।" wherever the model wrote one.
    pub bangla_punctuation: bool,
    /// How digits are written in Bangla sentences.
    pub bangla_digits: BanglaDigits,
    /// "press enter" at the end of a dictation is left out and Return is pressed after
    /// pasting. See [`strip_press_enter`].
    pub press_enter: bool,
}

impl Default for SmartEditing {
    fn default() -> Self {
        Self {
            remove_fillers: true,
            scratch_that: true,
            spoken_line_breaks: true,
            numbered_lists: true,
            end_with_period: true,
            bangla_punctuation: true,
            bangla_digits: BanglaDigits::Keep,
            press_enter: true,
        }
    }
}

impl SmartEditing {
    #[cfg(test)]
    pub const fn disabled() -> Self {
        Self {
            remove_fillers: false,
            scratch_that: false,
            spoken_line_breaks: false,
            numbered_lists: false,
            end_with_period: false,
            bangla_punctuation: false,
            bangla_digits: BanglaDigits::Keep,
            press_enter: false,
        }
    }

    pub const fn is_enabled(self) -> bool {
        self.remove_fillers
            || self.scratch_that
            || self.spoken_line_breaks
            || self.numbered_lists
            || self.end_with_period
            || self.bangla_punctuation
            || !matches!(self.bangla_digits, BanglaDigits::Keep)
    }
}

/// Digits in sentences that contain Bangla.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BanglaDigits {
    /// As the model wrote them.
    #[default]
    Keep,
    /// Bangla digits: ১২৩.
    Bangla,
    /// Latin digits: 123.
    Latin,
}

impl BanglaDigits {
    pub const ALL: [Self; 3] = [Self::Keep, Self::Bangla, Self::Latin];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Keep => "Keep",
            Self::Bangla => "\u{09e7}\u{09e8}\u{09e9}",
            Self::Latin => "123",
        }
    }

    pub const fn encoded(self) -> u8 {
        match self {
            Self::Keep => 0,
            Self::Bangla => 1,
            Self::Latin => 2,
        }
    }

    pub const fn decode(value: u8) -> Self {
        match value {
            1 => Self::Bangla,
            2 => Self::Latin,
            _ => Self::Keep,
        }
    }
}

/// The dictation without a closing "press enter" (or "press return"), when it ends with
/// one; the rest can be empty when that was all that was said. Only the very end counts,
/// so "press enter to continue" in the middle of a sentence is left as it is.
pub fn strip_press_enter(text: &str) -> Option<String> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)(?:^|[\s,;:-]+)(?:press\s+(?:enter|return)|\u{09aa}\u{09cd}\u{09b0}\u{09c7}\u{09b8}\s+\u{098f}\u{09a8}\u{09cd}\u{099f}\u{09be}\u{09b0})[\s.!?\u{0964}]*$",
        )
        .expect("press enter pattern")
    });
    let found = pattern.find(text.trim_end())?;
    // "Tell the user to press enter" is about the key, not for Hello.
    const ABOUT_THE_KEY: &[&str] = &[
        "to", "must", "should", "can", "could", "will", "would", "cannot", "i", "you", "we",
        "they", "he", "she", "user", "users", "people", "not", "never", "don't", "didn't", "or",
        "when", "if",
    ];
    if word_before(text, &found).is_some_and(|word| ABOUT_THE_KEY.contains(&word.as_str())) {
        return None;
    }
    Some(text[..found.start()].trim().to_string())
}

pub fn apply(text: &str, options: SmartEditing) -> String {
    if !options.is_enabled() || text.trim().is_empty() {
        return text.to_string();
    }
    let mut text = text.to_string();
    if options.scratch_that {
        text = apply_scratch_that(&text);
    }
    if options.remove_fillers {
        text = remove_fillers(&text);
    }
    if options.spoken_line_breaks {
        text = apply_line_breaks(&text);
    }
    if options.numbered_lists {
        text = apply_numbered_list(&text);
    }
    let text = tidy(&text);
    let text = if options.end_with_period {
        end_sentence(&text)
    } else {
        text
    };
    let text = if options.bangla_punctuation {
        bangla_full_stops(&text)
    } else {
        text
    };
    convert_digits(&text, options.bangla_digits)
}

fn is_bangla_digit(character: char) -> bool {
    ('\u{09e6}'..='\u{09ef}').contains(&character)
}

fn is_digit(character: char) -> bool {
    character.is_ascii_digit() || is_bangla_digit(character)
}

/// A full stop after Bangla becomes the dari, except inside a number like ৩.৫.
fn bangla_full_stops(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut output = String::with_capacity(text.len());
    for (index, &character) in characters.iter().enumerate() {
        if character == '.' {
            let previous = characters[..index].iter().rev().find(|previous| {
                !previous.is_whitespace()
                    && !matches!(previous, '"' | '\'' | ')' | '\u{201d}' | '\u{2019}')
            });
            let decimal = characters[..index]
                .last()
                .is_some_and(|last| is_digit(*last))
                && characters
                    .get(index + 1)
                    .is_some_and(|next| is_digit(*next));
            if previous.is_some_and(|previous| is_bangla(*previous)) && !decimal {
                output.push('\u{0964}');
                continue;
            }
        }
        output.push(character);
    }
    output
}

/// Rewrites digits in sentences that contain Bangla letters. Latin digits are also used
/// in sentences without Bangla, so only Bangla → Latin applies to the whole text.
fn convert_digits(text: &str, choice: BanglaDigits) -> String {
    match choice {
        BanglaDigits::Keep => text.to_string(),
        BanglaDigits::Latin => text
            .chars()
            .map(|character| {
                if is_bangla_digit(character) {
                    char::from(b'0' + (character as u32 - 0x09e6) as u8)
                } else {
                    character
                }
            })
            .collect(),
        BanglaDigits::Bangla => {
            let mut output = String::with_capacity(text.len() * 2);
            let mut sentence = String::new();
            let flush = |sentence: &mut String, output: &mut String| {
                let bangla = sentence
                    .chars()
                    .any(|character| is_bangla(character) && !is_bangla_digit(character));
                for character in sentence.chars() {
                    if bangla && character.is_ascii_digit() {
                        output.push(
                            char::from_u32(0x09e6 + u32::from(character as u8 - b'0'))
                                .unwrap_or(character),
                        );
                    } else {
                        output.push(character);
                    }
                }
                sentence.clear();
            };
            for character in text.chars() {
                sentence.push(character);
                if is_sentence_end(character) || character == '\u{0964}' {
                    flush(&mut sentence, &mut output);
                }
            }
            flush(&mut sentence, &mut output);
            output
        }
    }
}

/// Bangla letters, vowel signs and digits (U+0980–U+09FF).
fn is_bangla(character: char) -> bool {
    ('\u{0980}'..='\u{09FF}').contains(&character)
}

/// Adds a full stop when the text ends in a word, so the next dictation starts a new
/// sentence. Bangla takes the dari ("।"). Text ending in punctuation is left alone.
fn end_sentence(text: &str) -> String {
    let Some(last) = text.chars().next_back() else {
        return text.to_string();
    };
    let text = if is_bangla(last) {
        format!("{text}\u{0964}")
    } else if last.is_alphanumeric() {
        format!("{text}.")
    } else {
        text.to_string()
    };
    mark_question(&text)
}

/// Ends every sentence that is clearly an English question with "?" instead of ".", in the
/// middle of a dictation too. Speech models and AI polish often leave the mark out when the
/// voice doesn't rise. A dot inside a word ("Next.js", "1.5"), after a short form ("Mr.",
/// "e.g.") or in "..." is left alone.
pub fn mark_question(text: &str) -> String {
    const SHORT_FORMS: &[&str] = &[
        "mr", "mrs", "ms", "dr", "st", "vs", "etc", "e.g", "i.e", "no", "approx", "jr", "sr",
    ];
    let characters: Vec<(usize, char)> = text.char_indices().collect();
    let mut output = String::with_capacity(text.len());
    let mut start = 0;
    for (position, &(index, character)) in characters.iter().enumerate() {
        if character != '.' {
            if is_sentence_end(character) || character == '\u{0964}' {
                output.push_str(&text[start..index + character.len_utf8()]);
                start = index + character.len_utf8();
            }
            continue;
        }
        let next = characters.get(position + 1).map(|(_, next)| *next);
        let previous = position.checked_sub(1).map(|before| characters[before].1);
        if previous == Some('.')
            || next == Some('.')
            || next.is_some_and(|next| !next.is_whitespace())
        {
            continue;
        }
        let sentence = &text[start..index];
        let last_word = sentence
            .split_whitespace()
            .next_back()
            .unwrap_or("")
            .trim_start_matches(|character: char| !character.is_alphanumeric())
            .to_lowercase();
        if last_word.chars().count() <= 1 || SHORT_FORMS.contains(&last_word.as_str()) {
            continue;
        }
        output.push_str(sentence);
        output.push(if is_question(sentence) { '?' } else { '.' });
        start = index + 1;
    }
    output.push_str(&text[start..]);
    output
}

/// Whether one sentence asks something, from how it starts ("is there", "how many boxes
/// do", "can you") or ends ("what do you think"). Unsure means no: "When I get home, call
/// me", "What I want is a table" and "Do the design first" are not questions.
fn is_question(sentence: &str) -> bool {
    const OPENERS: &[&str] = &[
        "so", "and", "also", "ok", "okay", "but", "or", "well", "then", "now", "hey", "like",
    ];
    const ASKING: &[&str] = &[
        "what", "how", "when", "where", "who", "which", "whose", "whom",
    ];
    const HELPERS: &[&str] = &[
        "do", "does", "did", "is", "are", "was", "were", "am", "can", "could", "should", "will",
        "would", "have", "has",
    ];
    const PEOPLE: &[&str] = &["i", "you", "we", "they"];
    const SUBJECTS: &[&str] = &[
        "i",
        "you",
        "we",
        "they",
        "he",
        "she",
        "it",
        "this",
        "that",
        "these",
        "those",
        "there",
        "the",
        "my",
        "your",
        "our",
        "his",
        "her",
        "their",
        "any",
        "anyone",
        "everything",
        "everyone",
        "someone",
    ];
    let spoken: Vec<&str> = sentence
        .split_whitespace()
        .map(|word| word.trim_matches(|character: char| !character.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .collect();
    let opening = spoken
        .iter()
        .take_while(|word| OPENERS.contains(&word.to_lowercase().as_str()))
        .count();
    let spoken = &spoken[opening..];
    let words: Vec<String> = spoken.iter().map(|word| word.to_lowercase()).collect();
    let word = |index: usize| words.get(index).map_or("", String::as_str);
    if words.len() < 2 {
        return false;
    }
    // "… what do you think", "… what do you think about that".
    let thinking = ["what", "do", "you", "think"];
    if let Some(at) = words.windows(4).rposition(|four| four == thinking)
        && words.len() - at <= 7
    {
        return true;
    }
    let (first, second) = (word(0), word(1));
    if first == "why" {
        return true;
    }
    if ASKING.contains(&first) {
        if matches!(second, "about") && matches!(first, "what" | "how") {
            return true;
        }
        // "Which is why …" continues the sentence before it.
        if HELPERS.contains(&second) {
            return first != "which";
        }
        // "How many boxes do we have", but not "What I want is" or "How the page is built".
        return !SUBJECTS.contains(&second) && (2..=3).any(|index| HELPERS.contains(&word(index)));
    }
    match first {
        // "Do the design", "Have it ready" are requests.
        "do" | "have" => PEOPLE.contains(&second),
        "is" | "are" | "was" | "were" | "can" | "could" | "should" | "would" | "does" | "did"
        | "has" => {
            SUBJECTS.contains(&second) || spoken[1].chars().next().is_some_and(char::is_uppercase)
        }
        "will" | "may" | "am" | "shall" => SUBJECTS.contains(&second),
        // "Don't we need …", "Isn't it ready", but not "Don't use a white background".
        "don't" | "doesn't" | "didn't" | "isn't" | "aren't" | "wasn't" | "weren't" | "can't"
        | "couldn't" | "shouldn't" | "won't" | "wouldn't" | "haven't" | "hasn't" => {
            SUBJECTS.contains(&second)
        }
        _ => false,
    }
}

fn is_sentence_end(character: char) -> bool {
    matches!(character, '.' | '!' | '?' | '\n')
}

fn capitalize_first(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

/// Uppercases the first letter of `rest` when it begins a new sentence.
fn join_sentence(kept: &str, rest: &str) -> String {
    let rest = rest.trim_start();
    let starts_sentence = kept.trim_end().chars().last().is_none_or(is_sentence_end);
    let rest = if starts_sentence {
        capitalize_first(rest)
    } else {
        rest.to_string()
    };
    match (kept.trim_end().is_empty(), rest.is_empty()) {
        (true, _) => rest,
        (false, true) => kept.trim_end().to_string(),
        (false, false) if kept.ends_with('\n') => format!("{kept}{rest}"),
        (false, false) => format!("{} {rest}", kept.trim_end()),
    }
}

/// The word right before a spoken command, when nothing separates them: with a comma or a
/// full stop in between, what was said before is finished.
fn word_before(text: &str, found: &regex::Match<'_>) -> Option<String> {
    if found.as_str().trim_start().starts_with([',', ';', ':']) {
        return None;
    }
    let before = text[..found.start()].trim_end_matches([' ', '\t']);
    before
        .ends_with(char::is_alphanumeric)
        .then(|| before.split_whitespace().next_back().map(plain_word))?
}

/// The word right after a spoken command, when nothing separates them.
fn word_after(text: &str, found: &regex::Match<'_>) -> Option<String> {
    if !found.as_str().trim_end().ends_with(char::is_alphanumeric) {
        return None;
    }
    text[found.end()..]
        .trim_start_matches([' ', '\t'])
        .split_whitespace()
        .next()
        .map(plain_word)
}

fn plain_word(word: &str) -> String {
    word.trim_matches(|character: char| !character.is_alphanumeric())
        .replace('\u{2019}', "'")
        .to_lowercase()
}

/// Words that make the next words a thing being talked about ("a new line", "the number
/// one reason").
const POINTS_AT: &[&str] = &[
    "a", "an", "the", "this", "that", "these", "each", "every", "another", "any", "some", "one",
    "no", "my", "your", "our", "his", "her", "its", "their", "which", "entire", "whole",
];

fn scratch_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"(?i)\b(?:no,?\s+)?scratch\s+that\b[.,!?;:]*").unwrap())
}

/// "Scratch that off the list", "let's scratch that idea", "can you scratch that".
fn talks_about_scratching(text: &str, found: &regex::Match<'_>) -> bool {
    const BEFORE: &[&str] = &[
        "to", "let's", "lets", "can", "could", "should", "must", "will", "would", "i", "you", "we",
        "they", "not", "don't", "never",
    ];
    const AFTER: &[&str] = &[
        "off", "from", "out", "idea", "plan", "part", "one", "item", "section", "option",
        "version", "itch", "surface", "record",
    ];
    word_before(text, found).is_some_and(|word| BEFORE.contains(&word.as_str()))
        || word_after(text, found).is_some_and(|word| AFTER.contains(&word.as_str()))
}

/// Removes each "scratch that" together with the sentence spoken right before it.
fn apply_scratch_that(text: &str) -> String {
    let mut text = text.to_string();
    while let Some(found) = scratch_pattern()
        .find_iter(&text)
        .find(|found| !talks_about_scratching(&text, found))
    {
        let prefix =
            text[..found.start()].trim_end_matches(|c: char| c.is_whitespace() || c == ',');
        let body = prefix
            .strip_suffix(|c: char| matches!(c, '.' | '!' | '?'))
            .unwrap_or(prefix);
        let cut = body.rfind(is_sentence_end).map_or(0, |index| index + 1);
        let kept = &text[..cut];
        let rest = text[found.end()..].to_string();
        text = join_sentence(kept, &rest);
    }
    text
}

fn is_filler(word: &str) -> bool {
    let word = word.to_lowercase();
    let only = |allowed: &str| word.chars().all(|c| allowed.contains(c));
    match word.as_str() {
        "er" | "erm" | "uhm" | "umm" | "uhh" | "hmm" | "hm" | "mm" | "mmm" => true,
        _ => {
            (word.starts_with("um") && word.len() <= 5 && only("um"))
                || (word.starts_with("uh") && word.len() <= 5 && only("uh"))
                || (word.starts_with("hmm") && only("hm"))
        }
    }
}

/// Drops hesitation words, moving sentence-ending punctuation to the previous
/// word and re-capitalizing a sentence whose first word was a filler.
fn remove_fillers(text: &str) -> String {
    text.split('\n')
        .map(remove_fillers_in_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn remove_fillers_in_line(line: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut capitalize_next = false;
    for token in line.split_whitespace() {
        let core = token.trim_end_matches(|c: char| c.is_ascii_punctuation() || c == '…');
        let trailing = &token[core.len()..];
        if !core.is_empty() && is_filler(core) {
            let sentence_end = trailing.chars().find(|c| matches!(c, '.' | '!' | '?'));
            let at_sentence_start = kept
                .last()
                .is_none_or(|previous| previous.ends_with(['.', '!', '?']));
            if let Some(end) = sentence_end {
                match kept.last_mut() {
                    Some(previous) if !previous.ends_with(['.', '!', '?']) => {
                        previous.truncate(previous.trim_end_matches([',', ';', ':']).len());
                        previous.push(end);
                        capitalize_next = true;
                    }
                    _ => capitalize_next |= at_sentence_start,
                }
            } else if at_sentence_start && core.chars().next().is_some_and(char::is_uppercase) {
                capitalize_next = true;
            }
            continue;
        }
        if capitalize_next {
            kept.push(capitalize_first(token));
            capitalize_next = false;
        } else {
            kept.push(token.to_string());
        }
    }
    kept.join(" ")
}

fn line_break_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)[ \t]*,?[ \t]*\bnew[ \t]+(line|paragraph)\b[.,!?;:]*[ \t]*").unwrap()
    })
}

/// "Add a new line to the chart", "the new line item".
fn talks_about_a_line(text: &str, found: &regex::Match<'_>) -> bool {
    const AFTER: &[&str] = &["of", "item", "items", "break", "breaks", "character"];
    word_before(text, found).is_some_and(|word| POINTS_AT.contains(&word.as_str()))
        || word_after(text, found).is_some_and(|word| AFTER.contains(&word.as_str()))
}

fn apply_line_breaks(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut last = 0;
    let mut capitalize_next = false;
    for captures in line_break_pattern().captures_iter(text) {
        let whole = captures.get(0).unwrap();
        if talks_about_a_line(text, &whole) {
            continue;
        }
        let before = &text[last..whole.start()];
        output.push_str(&if capitalize_next {
            capitalize_first(before)
        } else {
            before.to_string()
        });
        let paragraph = captures[1].eq_ignore_ascii_case("paragraph");
        output.push_str(if paragraph { "\n\n" } else { "\n" });
        capitalize_next = true;
        last = whole.end();
    }
    let rest = &text[last..];
    output.push_str(&if capitalize_next {
        capitalize_first(rest)
    } else {
        rest.to_string()
    });
    output
}

fn list_marker_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)\bnumber\s+(one|two|three|four|five|six|seven|eight|nine|ten|[1-9]|10)\b[.,:;]?\s*",
        )
        .unwrap()
    })
}

fn marker_value(word: &str) -> Option<usize> {
    let words = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    word.parse::<usize>().ok().or_else(|| {
        words
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(word))
            .map(|index| index + 1)
    })
}

fn clean_item(item: &str) -> String {
    let mut item = item.trim().trim_end_matches([',', ';']).trim_end();
    for joiner in [" and then", " and", " then"] {
        if item.len() > joiner.len() && item.to_lowercase().ends_with(joiner) {
            item = item[..item.len() - joiner.len()]
                .trim_end_matches([',', ';'])
                .trim_end();
        }
    }
    capitalize_first(item.trim_end_matches('.'))
}

/// Formats "number one … number two …" as a numbered list. Requires at least two
/// markers counting up from one, so an isolated "number one" is left untouched.
fn apply_numbered_list(text: &str) -> String {
    let markers: Vec<_> = list_marker_pattern().captures_iter(text).collect();
    if markers.len() < 2 {
        return text.to_string();
    }
    let sequential = markers
        .iter()
        .enumerate()
        .all(|(index, captures)| marker_value(&captures[1]) == Some(index + 1));
    // "Number one is price and number two is quality", "our number one reason".
    const AFTER: &[&str] = &["is", "was", "are", "has", "in", "of", "on", "for"];
    let talked_about = markers.iter().any(|captures| {
        let marker = captures.get(0).unwrap();
        word_before(text, &marker).is_some_and(|word| POINTS_AT.contains(&word.as_str()))
            || word_after(text, &marker).is_some_and(|word| AFTER.contains(&word.as_str()))
    });
    if !sequential || talked_about {
        return text.to_string();
    }
    let intro = text[..markers[0].get(0).unwrap().start()].trim();
    let mut items = Vec::new();
    for (index, captures) in markers.iter().enumerate() {
        let start = captures.get(0).unwrap().end();
        let end = markers
            .get(index + 1)
            .map_or(text.len(), |next| next.get(0).unwrap().start());
        items.push(&text[start..end]);
    }
    // Text after the last item's first sentence end is an outro, not part of the item.
    let mut outro = "";
    if let Some(last) = items.last_mut()
        && let Some(position) = last.find(['.', '!', '?'])
        && !last[position + 1..].trim().is_empty()
    {
        outro = last[position + 1..].trim();
        *last = &last[..position];
    }
    let mut output = String::new();
    if !intro.is_empty() {
        let intro = intro.trim_end_matches([',', ';']);
        output.push_str(intro);
        if !intro.ends_with([':', '.', '!', '?']) {
            output.push(':');
        }
        output.push('\n');
    }
    let list = items
        .iter()
        .enumerate()
        .map(|(index, item)| format!("{}. {}", index + 1, clean_item(item)))
        .collect::<Vec<_>>()
        .join("\n");
    output.push_str(&list);
    if !outro.is_empty() {
        output.push('\n');
        output.push_str(&capitalize_first(outro));
    }
    output
}

/// Collapses doubled spaces and stray spaces before punctuation, line by line.
fn tidy(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut tidied = String::with_capacity(line.len());
            for character in line.chars() {
                if matches!(character, ',' | '.' | '!' | '?' | ';' | ':') && tidied.ends_with(' ') {
                    tidied.pop();
                }
                if character == ',' && tidied.ends_with(',') {
                    continue;
                }
                tidied.push(character);
            }
            tidied
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every rule except the closing full stop, which has its own tests.
    fn all(text: &str) -> String {
        apply(
            text,
            SmartEditing {
                end_with_period: false,
                ..SmartEditing::default()
            },
        )
    }

    #[test]
    fn ends_an_unfinished_sentence_with_a_full_stop() {
        let options = SmartEditing::default();
        assert_eq!(apply("I will call you", options), "I will call you.");
        assert_eq!(apply("Are you coming?", options), "Are you coming?");
        assert_eq!(apply("Done.", options), "Done.");
        assert_eq!(apply("um", options), "");
        assert_eq!(apply("call me at 5", options), "call me at 5.");
        assert_eq!(apply("আমি আসছি", options), "আমি আসছি।");
        assert_eq!(apply("আমি আসছি।", options), "আমি আসছি।");
        assert_eq!(apply("কালকে meeting", options), "কালকে meeting.");
        let only_period = SmartEditing {
            end_with_period: true,
            ..SmartEditing::disabled()
        };
        assert_eq!(apply("see you soon ", only_period), "see you soon.");
    }

    #[test]
    fn questions_end_with_a_question_mark() {
        let options = SmartEditing::default();
        // From the owner's dictations, which all came out with a full stop.
        for question in [
            "What do you think",
            "Is it live already",
            "So how many videos have audio but no video",
            "Do you think we should need that as well",
            "Why we need payment method",
            "Can you check if this is also a similar thing or not",
            "I think that's not needed. What do you think",
            "I was thinking about a Next.js app what do you think about that",
            "Will that be fine",
            "How about Monday",
            "Is Hello live",
        ] {
            assert_eq!(apply(question, options), format!("{question}?"));
            assert_eq!(
                apply(&format!("{question}."), options),
                format!("{question}?")
            );
        }
        for statement in [
            "When I get home I will call you",
            "What I want is a table",
            "Do the design first",
            "Do not use a white background",
            "Have it ready by Monday",
            "Which is why we moved it",
            "How the page is built matters",
            "Can",
            "Will Smith called",
            "Is it done? I think so",
        ] {
            assert_eq!(apply(statement, options), format!("{statement}."));
        }
        // Dots that belong together are left alone.
        assert_eq!(mark_question("What is it..."), "What is it...");
    }

    #[test]
    fn a_question_in_the_middle_gets_its_mark_too() {
        assert_eq!(
            mark_question("Remove the payment method. Why do we need it. Send it today."),
            "Remove the payment method. Why do we need it? Send it today."
        );
        assert_eq!(
            mark_question("Don't we need a section for this. Add it at the end."),
            "Don't we need a section for this? Add it at the end."
        );
        assert_eq!(
            mark_question("Can you check it.\nThen tell me what you think."),
            "Can you check it?\nThen tell me what you think."
        );
        // Statements and requests keep their full stop.
        for text in [
            "Don't use a white background. Make it short.",
            "What I want is a table. How the page is built matters.",
            "We use Next.js for the app. Version 1.5 is out.",
            "Is it ready? I think so.",
        ] {
            assert_eq!(mark_question(text), text);
        }
        // A short form is not the end of a sentence.
        assert_eq!(
            mark_question("Can Mr. Smith join the call."),
            "Can Mr. Smith join the call?"
        );
        assert_eq!(
            mark_question("Is it like a list, e.g. a table."),
            "Is it like a list, e.g. a table?"
        );
        // Bangla is left alone.
        assert_eq!(mark_question("তুমি কি আসবে।"), "তুমি কি আসবে।");
    }

    /// Shows what the question rule changes in the owner's History (on this Mac only).
    #[test]
    #[ignore = "reads the owner's History"]
    fn marks_questions_in_the_owners_history() {
        let path = crate::app_paths::support_dir()
            .unwrap()
            .join("history.json");
        let history: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let entries = history["entries"].as_array().unwrap();
        let mut changed = 0;
        for entry in entries {
            let text = entry["final_text"].as_str().unwrap_or("");
            let marked = mark_question(text);
            if marked != text {
                changed += 1;
                for (before, after) in text
                    .split_inclusive(['.', '?', '\n'])
                    .zip(marked.split_inclusive(['.', '?', '\n']))
                {
                    if before != after {
                        println!("CHANGED {}", after.trim());
                    }
                }
            }
        }
        println!("{changed} of {} dictations changed", entries.len());
    }

    #[test]
    fn press_enter_at_the_end_is_taken_off() {
        assert_eq!(
            strip_press_enter("Fix the login bug. Press enter."),
            Some("Fix the login bug.".into())
        );
        assert_eq!(
            strip_press_enter("can you check this press enter"),
            Some("can you check this".into())
        );
        assert_eq!(
            strip_press_enter("Send it, press return!"),
            Some("Send it".into())
        );
        assert_eq!(strip_press_enter("Press enter."), Some(String::new()));
        assert_eq!(
            strip_press_enter("কালকে দেখা হবে। প্রেস এন্টার"),
            Some("কালকে দেখা হবে।".into())
        );
        assert_eq!(strip_press_enter("Press enter to continue."), None);
        assert_eq!(strip_press_enter("I pressed enter twice"), None);
        assert_eq!(strip_press_enter("express enter"), None);
        assert_eq!(strip_press_enter(""), None);
    }

    #[test]
    fn bangla_full_stops_become_the_dari() {
        let options = SmartEditing {
            bangla_punctuation: true,
            ..SmartEditing::disabled()
        };
        assert_eq!(apply("আমি যাব. তুমি আসবে.", options), "আমি যাব। তুমি আসবে।");
        assert_eq!(apply("দাম ৩.৫ টাকা.", options), "দাম ৩.৫ টাকা।");
        assert_eq!(
            apply("See you at 5. ঠিক আছে.", options),
            "See you at 5. ঠিক আছে।"
        );
        assert_eq!(apply("Done.", options), "Done.");
    }

    #[test]
    fn digits_follow_the_bangla_digits_choice() {
        let bangla = SmartEditing {
            bangla_digits: BanglaDigits::Bangla,
            ..SmartEditing::disabled()
        };
        assert_eq!(
            apply("আমি 25 টা কিনব। Call me at 5.", bangla),
            "আমি ২৫ টা কিনব। Call me at 5."
        );
        let latin = SmartEditing {
            bangla_digits: BanglaDigits::Latin,
            ..SmartEditing::disabled()
        };
        assert_eq!(apply("আমি ২৫ টা কিনব।", latin), "আমি 25 টা কিনব।");
        assert_eq!(apply("আমি ২৫ টা", SmartEditing::disabled()), "আমি ২৫ টা");
    }

    #[test]
    fn disabled_options_leave_text_untouched() {
        let text = "Um, so new line scratch that number one a number two b";
        assert_eq!(apply(text, SmartEditing::disabled()), text);
    }

    #[test]
    fn removes_fillers_and_recapitalizes() {
        assert_eq!(all("Um, I think we should go."), "I think we should go.");
        assert_eq!(
            all("I think, uh, we should, umm, go now."),
            "I think, we should, go now."
        );
        assert_eq!(all("We are done, uh. Thanks."), "We are done. Thanks.");
        assert_eq!(all("Hmm. Okay then."), "Okay then.");
        assert_eq!(all("Uh."), "");
    }

    #[test]
    fn keeps_real_words_that_look_like_fillers() {
        let text = "The umbrella is under the hummingbird feeder, err on the side of caution.";
        assert_eq!(all(text), text);
        assert_eq!(all("Ah, I see. Mhm."), "Ah, I see. Mhm.");
    }

    #[test]
    fn scratch_that_removes_the_previous_sentence() {
        assert_eq!(
            all("Let's meet at five. Scratch that. Let's meet at six."),
            "Let's meet at six."
        );
        assert_eq!(
            all("Hello team. Let's meet at five scratch that let's meet at six."),
            "Hello team. Let's meet at six."
        );
        assert_eq!(all("Scratch that. Start over."), "Start over.");
        assert_eq!(all("Send the report. No, scratch that."), "");
    }

    #[test]
    fn commands_inside_normal_sentences_are_left_alone() {
        for said in [
            "Please scratch that off the list and send it.",
            "We should drop the budget. Let's scratch that idea and focus on the launch.",
            "Add a new line to the chart.",
            "Check the new line item on the invoice.",
            "Write a new paragraph about pricing.",
            "Number one is price and number two is quality.",
            "Our number one goal is speed and our number two goal is price.",
        ] {
            assert_eq!(all(said), said);
        }
        for said in [
            "Tell the user to press enter.",
            "You should press return",
            "It saves when you press enter.",
        ] {
            assert_eq!(strip_press_enter(said), None, "{said}");
        }
        // Still commands, also without a comma before them.
        assert_eq!(
            all("Hi Sam new line thanks for that"),
            "Hi Sam\nThanks for that"
        );
        assert_eq!(
            all("Book the small room scratch that book the hall."),
            "Book the hall."
        );
        assert_eq!(all("We meet at five. Scratch that."), "");
        assert_eq!(
            strip_press_enter("see you at five and press enter").as_deref(),
            Some("see you at five and")
        );
        assert_eq!(
            strip_press_enter("Okay just press enter").as_deref(),
            Some("Okay just")
        );
    }

    #[test]
    fn scratch_requires_the_full_phrase() {
        let text = "Don't scratch the paint. That cat will scratch.";
        assert_eq!(all(text), text);
    }

    #[test]
    fn spoken_line_breaks() {
        assert_eq!(
            all("Hi Sam, new line thanks for the update."),
            "Hi Sam\nThanks for the update."
        );
        assert_eq!(
            all("First point. New paragraph. Second point."),
            "First point.\n\nSecond point."
        );
    }

    #[test]
    fn numbered_lists() {
        assert_eq!(
            all("My list number one buy milk, number two call mom and number three book flights."),
            "My list:\n1. Buy milk\n2. Call mom\n3. Book flights"
        );
        assert_eq!(
            all("Number 1, eggs. Number 2, bread. That's all."),
            "1. Eggs\n2. Bread\nThat's all."
        );
    }

    #[test]
    fn isolated_or_unordered_numbers_are_not_lists() {
        let single = "This is our number one priority.";
        assert_eq!(all(single), single);
        let unordered = "Number two came before number one.";
        assert_eq!(all(unordered), unordered);
    }

    #[test]
    fn tidies_spacing() {
        assert_eq!(tidy("Hello ,  world ."), "Hello, world.");
    }

    #[test]
    fn settings_round_trip_and_default_on() {
        let decoded: SmartEditing = serde_json::from_str("{}").unwrap();
        assert_eq!(decoded, SmartEditing::default());
        assert!(decoded.is_enabled());
        let off: SmartEditing =
            serde_json::from_str(r#"{"remove_fillers":false,"scratch_that":false,"spoken_line_breaks":false,"numbered_lists":false,"end_with_period":false,"bangla_punctuation":false}"#)
                .unwrap();
        assert!(!off.is_enabled());
        // Settings written before 1.0.5 get the Bangla full stop on and digits kept.
        let old: SmartEditing = serde_json::from_str(r#"{"remove_fillers":false}"#).unwrap();
        assert!(old.bangla_punctuation);
        assert_eq!(old.bangla_digits, BanglaDigits::Keep);
    }
}
