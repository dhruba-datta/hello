//! Learning from the owner's own fixes, and names on screen.
//!
//! After a paste, Hello reads the same text field for a short while. When the owner
//! changes a word of the pasted text into a close spelling (a name the model got wrong,
//! "Druba" into "Dhruba"), the pair goes into the dictionary as a learned entry, so the
//! next dictation writes it right. Only the field that received the paste is read, never a
//! password field, and nothing leaves the Mac.
//!
//! Names on screen (off unless the owner turns it on): when a dictation starts, the names
//! visible in the front window become hints for that dictation.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static LEARN_FROM_EDITS: AtomicBool = AtomicBool::new(true);
static SCREEN_NAMES: AtomicBool = AtomicBool::new(false);
/// Each paste gets a number; a newer paste ends the watch on the older one.
static WATCH: AtomicU64 = AtomicU64::new(0);

/// How long the field is watched after a paste.
const WATCH_FOR: Duration = Duration::from_secs(45);
const POLL_EVERY: Duration = Duration::from_millis(700);
/// Fields with more text than this are not read.
const FIELD_LIMIT: usize = 20_000;
/// More changed words than this is a rewrite, not a fix.
const MAX_FIXES: usize = 3;

pub fn apply_settings(learn_from_edits: bool, screen_names: bool) {
    LEARN_FROM_EDITS.store(learn_from_edits, Ordering::Relaxed);
    SCREEN_NAMES.store(screen_names, Ordering::Relaxed);
    if !screen_names {
        crate::dictionary::set_screen_names(Vec::new());
    }
}

/// Starts watching the focused field for fixes to `pasted`, which was just pasted there.
pub fn watch(pasted: &str) {
    if !LEARN_FROM_EDITS.load(Ordering::Relaxed) || pasted.split_whitespace().count() == 0 {
        return;
    }
    let number = WATCH.fetch_add(1, Ordering::Relaxed) + 1;
    let pasted = even_spaces(pasted.trim());
    thread::spawn(move || {
        // Give the app time to show the pasted text.
        thread::sleep(Duration::from_millis(700));
        let Some(mut first) = crate::accessibility::focused_value(FIELD_LIMIT) else {
            return;
        };
        first.text = even_spaces(&first.text);
        if !first.text.contains(&pasted) {
            return;
        }
        let started = Instant::now();
        let mut last = first.text.clone();
        while started.elapsed() < WATCH_FOR && WATCH.load(Ordering::Relaxed) == number {
            thread::sleep(POLL_EVERY);
            match crate::accessibility::focused_value(FIELD_LIMIT) {
                Some(now)
                    if now.pid == first.pid
                        && now.element == first.element
                        && !was_sent(&last, &now.text) =>
                {
                    last = even_spaces(&now.text);
                }
                // Focus moved on, or the text was sent: judge what was last seen.
                _ => break,
            }
        }
        for (heard, fixed) in fixes(&first.text, &pasted, &last) {
            match crate::dictionary::learn(&fixed, &heard) {
                Ok(true) => tracing::info!("learned a spelling from an edit"),
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "could not save a learned spelling"),
            }
        }
    });
}

/// Web fields mix no-break spaces and invisible characters into their text.
fn even_spaces(text: &str) -> String {
    text.chars()
        .filter(|character| !matches!(character, '\u{200b}' | '\u{feff}'))
        .map(|character| {
            if character == '\u{a0}' {
                ' '
            } else {
                character
            }
        })
        .collect()
}

/// A chat field empties when its text is sent. That is not an edit, and the fixes made
/// just before it must still be learned.
fn was_sent(last: &str, now: &str) -> bool {
    now.trim().chars().count() * 2 < last.trim().chars().count()
}

/// The words of `pasted` (inside `before`) that the owner changed in `after` into a close
/// spelling, as (what Hello wrote, what the owner wrote).
pub fn fixes(before: &str, pasted: &str, after: &str) -> Vec<(String, String)> {
    let Some(start) = before.rfind(pasted) else {
        return Vec::new();
    };
    let end = start + pasted.len();
    // What changed: everything between the common start and the common end.
    let prefix = common_prefix(before, after);
    let suffix = common_suffix(&before[prefix..], &after[prefix..]);
    let (mut old_start, mut old_end) = (prefix, before.len() - suffix);
    let (mut new_start, mut new_end) = (prefix, after.len() - suffix);
    if old_start == old_end && new_start == new_end {
        return Vec::new();
    }
    // Widen both to whole words.
    while old_start > 0 && word_char_before(before, old_start) {
        old_start = previous_boundary(before, old_start);
        new_start = previous_boundary(after, new_start);
    }
    while old_end < before.len() && is_word_byte(before, old_end) {
        old_end = next_boundary(before, old_end);
        new_end = next_boundary(after, new_end);
    }
    while new_end < after.len() && is_word_byte(after, new_end) {
        new_end = next_boundary(after, new_end);
    }
    // Only edits inside the pasted text count.
    if old_start < start || old_end > end || new_start > new_end {
        return Vec::new();
    }
    let old: Vec<&str> = words(&before[old_start..old_end]);
    let new: Vec<&str> = words(&after[new_start..new_end]);
    if old.len() != new.len() || old.is_empty() {
        return Vec::new();
    }
    let pairs: Vec<(String, String)> = old
        .iter()
        .zip(&new)
        .filter(|(old, new)| old != new)
        .map(|(old, new)| (old.to_string(), new.to_string()))
        .collect();
    if pairs.len() > MAX_FIXES {
        return Vec::new();
    }
    pairs
        .into_iter()
        .filter(|(old, new)| is_spelling_fix(old, new))
        .collect()
}

/// A fix worth remembering: a name or word written differently, not a different word.
fn is_spelling_fix(old: &str, new: &str) -> bool {
    let new_length = new.chars().count();
    let old_length = old.chars().count();
    if new_length < 3 || old_length < 2 || new_length > 30 {
        return false;
    }
    if !new.chars().all(is_word_char) {
        return false;
    }
    let old_lower = old.to_lowercase();
    let new_lower = new.to_lowercase();
    if old_lower == new_lower {
        // Only capitals changed: worth keeping for names and brands ("github" → "GitHub").
        return new.chars().skip(1).any(char::is_uppercase)
            || (new.chars().next().is_some_and(char::is_uppercase)
                && old.chars().next().is_some_and(char::is_lowercase)
                && !is_common_word(&old_lower));
    }
    // A plain everyday word swapped for another is a change of mind, not a spelling.
    if is_common_word(&new_lower) {
        return false;
    }
    let distance = crate::dictionary::edit_distance(&old_lower, &new_lower);
    let longest = new_length.max(old_length);
    if old_lower.chars().next() != new_lower.chars().next() {
        return false;
    }
    // Names are often heard as a different, similar name ("Todd" for "Tawhid"): when both
    // words are capitalised, allow a bigger difference than for ordinary words.
    let names = new_length >= 4
        && old.chars().next().is_some_and(char::is_uppercase)
        && new.chars().next().is_some_and(char::is_uppercase);
    if names {
        distance * 3 <= longest * 2
    } else {
        distance * 2 <= longest
    }
}

fn is_common_word(word: &str) -> bool {
    const COMMON: &[&str] = &[
        "the",
        "and",
        "but",
        "for",
        "are",
        "was",
        "were",
        "this",
        "that",
        "with",
        "have",
        "has",
        "had",
        "not",
        "you",
        "your",
        "they",
        "them",
        "then",
        "than",
        "there",
        "their",
        "what",
        "when",
        "where",
        "which",
        "will",
        "would",
        "could",
        "should",
        "can",
        "about",
        "from",
        "into",
        "onto",
        "just",
        "like",
        "also",
        "very",
        "more",
        "most",
        "some",
        "time",
        "today",
        "tomorrow",
        "yesterday",
        "here",
        "now",
        "please",
        "thanks",
        "okay",
        "yes",
        "make",
        "made",
        "take",
        "send",
        "sent",
        "need",
        "want",
        "know",
        "think",
    ];
    COMMON.contains(&word)
}

/// Letters, digits, apostrophes and hyphens, and every Bangla sign (vowel signs and the
/// nukta are marks, which `is_alphanumeric` does not always count).
pub(crate) fn is_word_char(character: char) -> bool {
    character.is_alphanumeric()
        || character == '\''
        || character == '-'
        || ('\u{0980}'..='\u{09FF}').contains(&character)
}

fn words(text: &str) -> Vec<&str> {
    text.split(|character: char| !is_word_char(character))
        .filter(|word| !word.is_empty())
        .collect()
}

fn is_word_byte(text: &str, index: usize) -> bool {
    text[index..]
        .chars()
        .next()
        .is_some_and(|character| is_word_char(character) && character != '-')
}

fn word_char_before(text: &str, index: usize) -> bool {
    text[..index]
        .chars()
        .next_back()
        .is_some_and(|character| is_word_char(character) && character != '-')
}

fn previous_boundary(text: &str, index: usize) -> usize {
    text[..index]
        .char_indices()
        .next_back()
        .map_or(0, |(position, _)| position)
}

fn next_boundary(text: &str, index: usize) -> usize {
    text[index..]
        .chars()
        .next()
        .map_or(text.len(), |character| index + character.len_utf8())
}

fn common_prefix(left: &str, right: &str) -> usize {
    left.char_indices()
        .zip(right.chars())
        .find(|((_, left), right)| left != right)
        .map_or(left.len().min(right.len()), |((index, _), _)| index)
        .min(right.len())
}

fn common_suffix(left: &str, right: &str) -> usize {
    let mut length = 0;
    for (left, right) in left.chars().rev().zip(right.chars().rev()) {
        if left != right {
            break;
        }
        length += left.len_utf8();
    }
    // Keep the byte count on a boundary of both strings.
    while length > 0
        && (!left.is_char_boundary(left.len() - length)
            || !right.is_char_boundary(right.len() - length))
    {
        length -= 1;
    }
    length
}

/// Reads the names in the front window for the dictation that is starting, when the owner
/// turned that on. Runs in the background; the names apply as soon as they are read.
pub fn refresh_screen_names() {
    if !SCREEN_NAMES.load(Ordering::Relaxed) {
        return;
    }
    thread::spawn(|| {
        let Some(pid) = frontmost_pid() else {
            return;
        };
        let text = crate::accessibility::visible_text(pid);
        crate::dictionary::set_screen_names(names_in(&text));
    });
}

fn frontmost_pid() -> Option<i32> {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    let application = workspace.frontmostApplication()?;
    let pid = application.processIdentifier();
    (pid > 0 && pid != std::process::id() as i32).then_some(pid)
}

/// Names in on-screen text: capitalised words that are not at the start of a sentence
/// and not everyday words, plus words with inner capitals ("GitHub"), most frequent first.
pub fn names_in(texts: &[String]) -> Vec<String> {
    const MAX_NAMES: usize = 40;
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for text in texts {
        let mut sentence_start = true;
        for raw in text.split_whitespace() {
            let word = raw.trim_matches(|character: char| !character.is_alphanumeric());
            let ends_sentence = raw.ends_with(['.', '!', '?', ':']);
            let length = word.chars().count();
            let inner_capital = word.chars().skip(1).any(char::is_uppercase)
                && word.chars().any(char::is_lowercase);
            let capitalised = word.chars().next().is_some_and(char::is_uppercase)
                && word
                    .chars()
                    .skip(1)
                    .all(|character| !character.is_uppercase() || inner_capital);
            if (4..=24).contains(&length)
                && word.chars().all(|character| character.is_alphanumeric())
                && (inner_capital || (capitalised && !sentence_start))
                && !is_common_word(&word.to_lowercase())
            {
                *counts.entry(word.to_string()).or_default() += 1;
            }
            sentence_start = ends_sentence;
        }
    }
    let mut names: Vec<(String, usize)> = counts.into_iter().collect();
    names.sort_by(|(left_name, left), (right_name, right)| {
        right.cmp(left).then_with(|| left_name.cmp(right_name))
    });
    names
        .into_iter()
        .take(MAX_NAMES)
        .map(|(name, _)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_name_is_learned() {
        let before = "Notes: Please send the deck to Druba before lunch.";
        let pasted = "Please send the deck to Druba before lunch.";
        let after = "Notes: Please send the deck to Dhruba before lunch.";
        assert_eq!(
            fixes(before, pasted, after),
            vec![("Druba".to_string(), "Dhruba".to_string())]
        );
    }

    #[test]
    fn a_name_heard_as_another_name_is_learned() {
        // Heard on the owner's Mac: "Tawhid" came out as "Todd".
        let pasted = "My friend Todd sent the file today.";
        assert_eq!(
            fixes(pasted, pasted, "My friend Tawhid sent the file today."),
            vec![("Todd".to_string(), "Tawhid".to_string())]
        );
        // A different name with another first letter is a change of mind.
        assert!(fixes(pasted, pasted, "My friend Rina sent the file today.").is_empty());
        // Lower-case words still need a close spelling.
        assert!(fixes("send the doc", "send the doc", "send the dataset").is_empty());
    }

    #[test]
    fn a_fix_counts_when_the_message_is_sent_right_after() {
        let fixed = "Please add it in Cloudflare today.";
        assert!(was_sent(fixed, ""));
        assert!(was_sent(fixed, "Reply\u{2026}"));
        assert!(!was_sent(fixed, "Please add it in Cloudflare"));
        assert_eq!(even_spaces("Please\u{a0}add\u{200b} it"), "Please add it");
    }

    #[test]
    fn capitals_on_a_brand_are_learned() {
        let pasted = "push it to github today";
        assert_eq!(
            fixes(pasted, pasted, "push it to GitHub today"),
            vec![("github".to_string(), "GitHub".to_string())]
        );
    }

    #[test]
    fn rewrites_and_other_words_are_not_learned() {
        let pasted = "send it tomorrow";
        // A different everyday word.
        assert!(fixes(pasted, pasted, "send it today").is_empty());
        // A whole new sentence.
        assert!(fixes(pasted, pasted, "we can talk about this on Monday instead").is_empty());
        // Unrelated spelling.
        assert!(fixes("call Rina now", "call Rina now", "call Maya now").is_empty());
        // Nothing changed.
        assert!(fixes(pasted, pasted, pasted).is_empty());
        // Text typed after the paste is not a fix.
        assert!(fixes(pasted, pasted, "send it tomorrow and Dhruba").is_empty());
    }

    #[test]
    fn edits_outside_the_paste_are_ignored() {
        let before = "Hi Rina, send it to Druba";
        let pasted = "send it to Druba";
        assert!(fixes(before, pasted, "Hi Reena, send it to Druba").is_empty());
    }

    #[test]
    fn bangla_fixes_are_learned() {
        let pasted = "আমি ঢাকায় যাবো";
        assert_eq!(
            fixes(pasted, pasted, "আমি ঢাকাতে যাবো"),
            vec![("ঢাকায়".to_string(), "ঢাকাতে".to_string())]
        );
    }

    #[test]
    fn names_on_screen_skip_sentence_starts_and_everyday_words() {
        let texts = vec![
            "Meeting with Tawhid and Ali about Operavo. Tomorrow we ship.".to_string(),
            "Ask Tawhid: the GitHub link is ready".to_string(),
        ];
        let names = names_in(&texts);
        assert_eq!(names[0], "Tawhid", "seen twice, so first");
        assert!(names.contains(&"Operavo".to_string()));
        assert!(names.contains(&"GitHub".to_string()));
        assert!(!names.contains(&"Meeting".to_string()));
        assert!(!names.contains(&"Tomorrow".to_string()));
        assert!(
            !names.contains(&"Ali".to_string()),
            "names under 4 letters are skipped"
        );
    }
}
