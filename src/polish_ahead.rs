//! AI polish that starts while the owner is still speaking.
//!
//! Polish takes about 35 ms a word, so a minute of speech used to wait several seconds
//! after the key was released. During a long recording Hello now transcribes what was said
//! so far, at pauses, and polishes the finished sentences in the background.
//!
//! This work is only a head start. The finished recording is still transcribed as a whole,
//! and an early sentence is used only when the words of that transcription match the words
//! it was made from. Sentences that were heard differently are polished again; when too
//! few match, the whole dictation is polished as before.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::context::ContextSnapshot;

/// Fewer new words than this are not worth a run of the model.
const MIN_NEW_WORDS: usize = 25;
/// How often a recording is checked for a new piece.
const CHECK_EVERY: Duration = Duration::from_secs(1);
/// Words that take back what was just said. Near the start of the rest they may be about
/// an early sentence, so the whole dictation is polished again.
const TAKES_BACK: &[&str] = &[
    "wait", "sorry", "scratch", "mean", "actually", "rather", "instead",
];
const TAKES_BACK_WITHIN: usize = 6;
/// More stretches than this to polish one by one take longer than the whole text at once.
const MAX_OPEN: usize = 3;
/// A shorter sentence could match somewhere else by chance, so it only counts right after
/// the one before it.
const MIN_WORDS_TO_FIND: usize = 4;

/// A piece that stops on one of these stopped in the middle of a sentence.
const UNFINISHED: &[&str] = &[
    "a", "an", "and", "because", "but", "for", "if", "like", "of", "or", "so", "that", "the", "to",
    "with",
];

/// The head start of one recording.
pub struct Ahead {
    /// The recording ended: no new piece is started.
    closed: AtomicBool,
    /// Samples of the recording already taken.
    from: AtomicUsize,
    checked: Mutex<Instant>,
    done: Mutex<Done>,
}

#[derive(Default)]
struct Done {
    /// Everything recognised so far, piece by piece.
    spoken: String,
    tone: Option<&'static str>,
    parts: Vec<Part>,
}

/// Finished sentences, polished together.
struct Part {
    /// The words they were made from, as `plain` sees them.
    words: Vec<String>,
    polished: String,
}

/// One stretch of the whole dictation, in order.
#[derive(Debug, Eq, PartialEq)]
pub enum Stretch {
    /// Polished while the owner was speaking.
    Done(String),
    /// Still to polish, as spoken.
    Open(String),
}

/// The words of all `parts`, in order.
fn words_of(parts: &[Part]) -> Vec<String> {
    parts.iter().flat_map(|part| part.words.clone()).collect()
}

impl Ahead {
    pub fn new() -> Self {
        Self {
            closed: AtomicBool::new(false),
            from: AtomicUsize::new(0),
            checked: Mutex::new(Instant::now()),
            done: Mutex::default(),
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Where the next piece starts, when it is time to look for one.
    pub fn due(&self) -> Option<usize> {
        let mut checked = lock(&self.checked);
        if self.is_closed() || checked.elapsed() < CHECK_EVERY {
            return None;
        }
        *checked = Instant::now();
        Some(self.from.load(Ordering::Relaxed))
    }

    pub fn taken_through(&self, sample: usize) {
        self.from.store(sample, Ordering::Relaxed);
    }

    /// Adds a recognised piece and polishes the sentences that are finished by now.
    pub fn add(&self, piece: &str) {
        self.add_with(piece, |text, tone| {
            let tone = tone.unwrap_or_else(|| {
                crate::polish::tone_for(&ContextSnapshot::capture().unwrap_or_default())
            });
            (
                crate::polish::polish_text(text, tone)
                    .inspect_err(|reason| tracing::info!(%reason, "no head start for AI polish"))
                    .ok(),
                tone,
            )
        });
    }

    fn add_with(
        &self,
        piece: &str,
        polish: impl Fn(&str, Option<&'static str>) -> (Option<String>, &'static str),
    ) {
        let mut done = lock(&self.done);
        if !done.spoken.is_empty() {
            let last = done.spoken.split_whitespace().next_back().map(plain);
            if last.is_some_and(|last| UNFINISHED.contains(&last.as_str())) {
                let kept = done.spoken.trim_end_matches(['.', '!', '?']).len();
                done.spoken.truncate(kept);
            }
            done.spoken.push(' ');
        }
        done.spoken.push_str(piece.trim());
        if self.is_closed() {
            return;
        }
        let mut options = crate::app_settings::smart_editing();
        options.end_with_period = false;
        let text = crate::smart_editing::apply(&done.spoken, options);
        let Some(rest) = rest_after(&text, &words_of(&done.parts)) else {
            return;
        };
        if rest.len() < MIN_NEW_WORDS {
            return;
        }
        let started = Instant::now();
        let (polished, tone) = polish(&rest.join(" "), done.tone);
        done.tone = Some(tone);
        let parts = polished.map_or_else(Vec::new, |polished| finished(&rest, &polished));
        if parts.is_empty() {
            return;
        }
        tracing::info!(
            sentences = parts.len(),
            words = words_of(&parts).len(),
            latency_ms = started.elapsed().as_millis() as u64,
            "AI polish got a head start"
        );
        done.parts.extend(parts);
    }

    /// `text`, the whole dictation, with the early sentences that match it. `None` when
    /// the head start is of no use. Waits for a piece being polished now.
    pub fn take(&self, text: &str, tone: &str) -> Option<Vec<Stretch>> {
        self.close();
        let done = lock(&self.done);
        if done.tone != Some(tone) {
            return None;
        }
        let stretches = stretches(text, &done.parts);
        tracing::info!(
            sentences = done.parts.len(),
            used = stretches.is_some(),
            "AI polish head start"
        );
        stretches
    }
}

/// Lines the early `parts` up with the words of `text`.
fn stretches(text: &str, parts: &[Part]) -> Option<Vec<Stretch>> {
    let all = rest_after(text, &[])?;
    let words: Vec<String> = all.iter().map(|word| plain(word)).collect();
    let mut stretches: Vec<Stretch> = Vec::new();
    let (mut at, mut missed, mut open_words) = (0, 0, 0);
    let mut open = |from: usize, to: usize, after_early: bool| {
        // Words that take back an early sentence need that sentence beside them.
        let takes_back = words[from..to]
            .iter()
            .take(TAKES_BACK_WITHIN)
            .any(|word| TAKES_BACK.contains(&word.as_str()));
        open_words += to - from;
        (!(after_early && takes_back)).then(|| Stretch::Open(all[from..to].join(" ")))
    };
    for part in parts {
        let length = part.words.len();
        let found = (at..=at + missed * 3 / 2).find(|&place| {
            let skipped = place - at;
            (skipped == 0 || (skipped >= 3 && length >= MIN_WORDS_TO_FIND))
                && words.get(place..place + length) == Some(&part.words[..])
        });
        let Some(place) = found else {
            missed += length;
            continue;
        };
        if place > at {
            stretches.push(open(at, place, !stretches.is_empty())?);
        }
        stretches.push(Stretch::Done(part.polished.clone()));
        (at, missed) = (place + length, 0);
    }
    if stretches.is_empty() {
        return None;
    }
    if at < words.len() {
        stretches.push(open(at, words.len(), true)?);
    }
    let opened = stretches
        .iter()
        .filter(|stretch| matches!(stretch, Stretch::Open(_)))
        .count();
    (opened <= MAX_OPEN && open_words * 4 <= words.len() * 3).then_some(stretches)
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

/// A word without its punctuation and capitals.
fn plain(word: &str) -> String {
    word.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The words of `text` after `words`, when it starts with exactly those. Text with line
/// breaks (spoken lists, "new line") is always polished whole.
fn rest_after<'a>(text: &'a str, words: &[String]) -> Option<Vec<&'a str>> {
    if text.contains('\n') {
        return None;
    }
    let all: Vec<&str> = text
        .split_whitespace()
        .filter(|word| !plain(word).is_empty())
        .collect();
    let matches = all.len() >= words.len()
        && all
            .iter()
            .zip(words)
            .all(|(word, expected)| plain(word) == *expected);
    matches.then(|| all[words.len()..].to_vec())
}

/// The polished sentences that are finished, each with the `spoken` words it covers. The
/// last sentence may still go on, so it is left out. A sentence whose place in what was
/// said can't be told for sure stays with the one before it.
fn finished(spoken: &[&str], polished: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    if polished.contains('\n') {
        return parts;
    }
    let said: Vec<String> = spoken.iter().map(|word| plain(word)).collect();
    let (mut from_word, mut from_text) = (0, 0);
    for start in sentence_starts(polished) {
        let sentences = polished[from_text..start].trim();
        let mut next = polished[start..]
            .split_whitespace()
            .map(plain)
            .filter(|word| !word.is_empty());
        let (Some(first), Some(second)) = (next.next(), next.next()) else {
            continue;
        };
        let Some(closing) = sentences.split_whitespace().next_back().map(plain) else {
            continue;
        };
        let length = sentences.split_whitespace().count();
        // The next sentence starts with the same two words in what was said, about as far
        // on as these sentences are long, and right after the word that closes them.
        let found = (from_word + 1..said.len().saturating_sub(1)).find(|&at| {
            let covered = at - from_word;
            said[at] == first
                && said[at + 1] == second
                && covered * 10 >= length * 7
                && covered <= length * 2 + 4
                && said[at.saturating_sub(6).max(from_word)..at].contains(&closing)
        });
        let Some(at) = found else {
            continue;
        };
        if crate::polish::accept(&spoken[from_word..at].join(" "), sentences).is_err() {
            continue;
        }
        parts.push(Part {
            words: said[from_word..at].to_vec(),
            polished: sentences.to_string(),
        });
        (from_word, from_text) = (at, start);
    }
    parts
}

/// Where every sentence after the first one starts.
fn sentence_starts(text: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let (mut ended, mut spaced) = (false, false);
    for (index, character) in text.char_indices() {
        if character.is_whitespace() {
            spaced = ended;
        } else {
            if spaced && character.is_uppercase() {
                starts.push(index);
            }
            ended = matches!(character, '.' | '!' | '?');
            spaced = false;
        }
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    const TONE: &str = "plain";
    const SAID: &str = "So first we need to fix the header on the home page because it looks broken and then please check the footer links on every page also the";
    const CLEAN: &str = "First, we need to fix the header on the home page because it looks broken. Then please check the footer links on every page. Also the";

    fn with_head_start() -> Ahead {
        let ahead = Ahead::new();
        ahead.add_with(SAID, |_, _| (Some(CLEAN.into()), TONE));
        ahead
    }

    fn done(text: &str) -> Stretch {
        Stretch::Done(text.into())
    }

    fn open(text: &str) -> Stretch {
        Stretch::Open(text.into())
    }

    #[test]
    fn finished_sentences_are_kept_and_the_open_one_waits() {
        let ahead = with_head_start();
        let whole = format!("{SAID} contact form is slow.");
        assert_eq!(
            ahead.take(&whole, TONE),
            Some(vec![
                done("First, we need to fix the header on the home page because it looks broken."),
                done("Then please check the footer links on every page."),
                open("also the contact form is slow."),
            ])
        );
        assert!(ahead.is_closed());
    }

    #[test]
    fn a_sentence_heard_differently_is_polished_again() {
        let whole = format!("{} contact form.", SAID.replace("header", "leader"));
        assert_eq!(
            with_head_start().take(&whole, TONE),
            Some(vec![
                open(
                    "So first we need to fix the leader on the home page because it looks broken and"
                ),
                done("Then please check the footer links on every page."),
                open("also the contact form."),
            ])
        );
    }

    #[test]
    fn a_pause_after_but_does_not_end_the_sentence() {
        let ahead = Ahead::new();
        let nothing = |_: &str, _: Option<&'static str>| (None, TONE);
        ahead.add_with("The page looks good but.", nothing);
        ahead.add_with("Now the footer is gone.", nothing);
        assert_eq!(
            lock(&ahead.done).spoken,
            "The page looks good but Now the footer is gone."
        );
    }

    #[test]
    fn a_head_start_that_is_no_use_is_dropped() {
        // Everything was recognised differently.
        let whole = format!(
            "{} contact form.",
            SAID.replace("header", "leader").replace("footer", "foot")
        );
        assert_eq!(with_head_start().take(&whole, TONE), None);
        // Another app, so another tone.
        let whole = format!("{SAID} contact form.");
        assert_eq!(with_head_start().take(&whole, "formal"), None);
        // What comes next takes back an early sentence.
        let whole = format!("{} no wait leave the footer", &SAID[..SAID.len() - 9]);
        assert_eq!(with_head_start().take(&whole, TONE), None);
        // Spoken lists and line breaks.
        let whole = format!("{SAID} contact form.\nThanks.");
        assert_eq!(with_head_start().take(&whole, TONE), None);
        // Most of the dictation came after the last piece.
        let whole = format!("{SAID} {}", "and more words ".repeat(40));
        assert_eq!(with_head_start().take(&whole, TONE), None);
    }

    #[test]
    fn nothing_starts_once_the_recording_ended() {
        let ahead = Ahead::new();
        ahead.close();
        ahead.add_with(SAID, |_, _| panic!("must not polish"));
        assert_eq!(ahead.take(SAID, TONE), None);
        assert_eq!(ahead.due(), None);
    }

    #[test]
    fn an_unclear_match_is_not_used() {
        let spoken: Vec<&str> = SAID.split_whitespace().collect();
        // One sentence only.
        assert!(finished(&spoken, "We need to fix the header.").is_empty());
        // The last sentence starts with words that were never said.
        let reworded = "Fix the header on the home page. Kindly review the footer links.";
        assert!(finished(&spoken, reworded).is_empty());
        assert!(sentence_starts("It costs 3.5 dollars today").is_empty());
    }
}
