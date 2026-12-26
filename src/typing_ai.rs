//! The AI parts of typing help, with the AI polish model on this Mac: a grammar check of
//! the sentence before the cursor, and finishing the sentence being typed (⌥Tab).
//!
//! Measured on an M4 with Qwen3 4B: the grammar prompt found all 35 test mistakes and changed
//! none of 23 correct sentences (case and punctuation aside), median 0.28 s. Finishing kept
//! the typed words in 20 of 20 sentences from History, median 0.68 s.

use std::time::Duration;

use crate::polish::{self, QuickError};

const GRAMMAR_SYSTEM: &str = "You proofread short messages by people whose first language is not English. Find grammar, spelling, tense, article, preposition and word order mistakes and fix them with the smallest change. Keep the words, meaning and tone. Don't make it more formal. A correct sentence stays exactly as it is. Return only the sentence.";

const GRAMMAR_EXAMPLES: [(&str, &str); 3] = [
    (
        "I am working here since three years.",
        "I have been working here for three years.",
    ),
    ("Thanks, that works for me.", "Thanks, that works for me."),
    (
        "Its ready, you can to check it now.",
        "It's ready, you can check it now.",
    ),
];

const FINISH_SYSTEM: &str = "You help someone finish the sentence they are typing. You get the text they wrote before it and the unfinished sentence. Return the whole sentence finished: start with exactly the words they already typed, then add the rest (usually 6 to 16 more words). Match their language, tone and style. Don't add names, numbers, dates or facts they haven't written; keep it general. Return only the sentence.";

const NEXT_SYSTEM: &str = "You help someone write a message. You get what they wrote so far. Return only the one sentence they would most likely write next (5 to 16 words), as them, not as a reply to them. Don't repeat or reword what they already wrote. Match their language, tone and style. Don't add names, numbers, dates or facts they haven't written; keep it general.";

/// The fewest and most words a checked sentence has.
const MIN_WORDS: usize = 3;
const MAX_WORDS: usize = 40;
/// Longest sentence checked, in characters: a fix deletes back one key press a character.
pub const MAX_SENTENCE_CHARS: usize = 240;
/// How much earlier text goes with a sentence to finish.
const FINISH_CONTEXT_CHARS: usize = 600;
const MAX_FINISH_WORDS: usize = 24;
/// Words typed before Hello offers to finish a sentence by itself: with fewer, the rest is a
/// guess.
const MIN_WORDS_TO_OFFER: usize = 2;

/// The sentence right before the caret, and the spaces after it.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Sentence {
    pub text: String,
    pub trailing: String,
}

/// Where the sentence being typed starts: after the last full stop, "?", "!" or "।"
/// followed by a space, or after the last line break.
fn sentence_start(text: &str) -> usize {
    let mut start = 0;
    let mut previous: Option<(usize, char)> = None;
    for (index, character) in text.char_indices() {
        if character == '\n' {
            start = index + 1;
        } else if character.is_whitespace()
            && let Some((end, mark)) = previous
            && matches!(mark, '.' | '!' | '?' | '\u{0964}')
        {
            start = end + mark.len_utf8();
        }
        previous = Some((index, character));
    }
    start
}

/// The finished words before the caret worth a grammar check: English, 3 to 40 words, no
/// links, code or other text that isn't a sentence.
pub fn sentence_before_caret(text: &str) -> Option<Sentence> {
    let body = text.trim_end_matches([' ', '\t']);
    let trailing = &text[body.len()..];
    if body.ends_with('\n') {
        return None;
    }
    let sentence = body[sentence_start(body)..].trim_start();
    let words: Vec<&str> = sentence.split_whitespace().collect();
    if !(MIN_WORDS..=MAX_WORDS).contains(&words.len())
        || sentence.chars().count() > MAX_SENTENCE_CHARS
        || !looks_like_english_prose(sentence, &words)
    {
        return None;
    }
    Some(Sentence {
        text: sentence.to_string(),
        trailing: trailing.to_string(),
    })
}

fn looks_like_english_prose(sentence: &str, words: &[&str]) -> bool {
    let allowed = |character: char| {
        character.is_ascii()
            || matches!(
                character,
                '\u{2019}' | '\u{201c}' | '\u{201d}' | '\u{2013}' | '\u{2014}' | '\u{2026}'
            )
    };
    if !sentence.chars().all(allowed)
        || sentence.contains("://")
        || sentence.contains([
            '@', '`', '{', '}', '<', '>', '_', '|', '\\', '#', '=', '*', '[', ']',
        ])
    {
        return false;
    }
    let wordy = words
        .iter()
        .filter(|word| {
            word.trim_matches(|character: char| !character.is_alphanumeric())
                .chars()
                .all(|character| {
                    character.is_ascii_alphabetic()
                        || character == '\''
                        || character == '\u{2019}'
                        || character == '-'
                })
        })
        .count();
    wordy * 5 >= words.len() * 4
}

/// The words of `text`, lowercased, without punctuation: a fix that only changes case or
/// punctuation isn't shown.
fn plain_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('\u{2019}', "'")
        .split(|character: char| !(character.is_alphanumeric() || character == '\''))
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// The model's answer, without quotes or a label around it.
fn first_line(reply: &str) -> &str {
    let line = reply.trim().lines().next().unwrap_or("").trim();
    let line = line.strip_prefix("Fixed:").unwrap_or(line).trim();
    let quoted = line.len() >= 2
        && ((line.starts_with('"') && line.ends_with('"'))
            || (line.starts_with('\u{201c}') && line.ends_with('\u{201d}')));
    if quoted {
        let mut characters = line.chars();
        characters.next();
        characters.next_back();
        characters.as_str().trim()
    } else {
        line
    }
}

/// The fix to offer for `original`, or `None` when the answer only restyles it, says
/// something else, or isn't a fix at all. Keeps the owner's own style: a sentence typed
/// without a full stop or a capital stays that way.
pub fn accept_fix(original: &str, reply: &str) -> Option<String> {
    let reply = first_line(reply);
    if reply.is_empty() || reply.contains('\n') {
        return None;
    }
    let before = plain_words(original);
    let after = plain_words(reply);
    if before == after || after.is_empty() {
        return None;
    }
    if after.len() * 10 < before.len() * 6 || after.len() > before.len() * 3 / 2 + 2 {
        return None;
    }
    if polish::loses_a_negation(&original.to_lowercase(), &reply.to_lowercase()) {
        return None;
    }
    let mut fixed = reply.to_string();
    let ends_a_sentence = |text: &str| text.ends_with(['.', '!', '?', '\u{2026}']);
    if !ends_a_sentence(original) && fixed.ends_with('.') && !fixed.ends_with("..") {
        fixed.pop();
    }
    let starts_lower = original.chars().next().is_some_and(char::is_lowercase);
    let first_word = fixed
        .split(|character: char| !(character.is_alphanumeric() || character == '\''))
        .next()
        .unwrap_or("");
    let keeps_capital = matches!(first_word, "I" | "I'm" | "I've" | "I'll" | "I'd");
    if starts_lower && !keeps_capital {
        let mut characters = fixed.chars();
        if let Some(first) = characters.next() {
            fixed = first.to_lowercase().chain(characters).collect();
        }
    }
    (fixed != original).then_some(fixed)
}

fn grammar_messages(sentence: &str) -> Vec<serde_json::Value> {
    let mut messages = vec![serde_json::json!({"role": "system", "content": GRAMMAR_SYSTEM})];
    for (wrong, right) in GRAMMAR_EXAMPLES {
        messages.push(serde_json::json!({"role": "user", "content": wrong}));
        messages.push(serde_json::json!({"role": "assistant", "content": right}));
    }
    messages.push(serde_json::json!({"role": "user", "content": sentence}));
    messages
}

/// Checks one sentence. `Ok(None)` means it is fine. Doesn't wait for the model to load.
pub fn check(sentence: &str) -> Result<Option<String>, QuickError> {
    let tokens = polish::estimated_tokens(sentence);
    let reply = polish::quick_chat(
        grammar_messages(sentence),
        tokens * 2 + 24,
        Duration::from_secs(4),
        false,
    )?;
    Ok(accept_fix(sentence, &reply))
}

/// The text before the caret split into the earlier text (its end) and the sentence being
/// typed, which may be empty right after a full stop.
pub fn split_for_finish(text: &str) -> (String, String) {
    let start = sentence_start(text);
    let current = text[start..].trim_start().to_string();
    let earlier = text[..start].trim_end();
    let count = earlier.chars().count();
    let earlier: String = earlier
        .chars()
        .skip(count.saturating_sub(FINISH_CONTEXT_CHARS))
        .collect();
    (earlier, current)
}

/// `text` without `prefix` at its start, comparing letters without case.
fn strip_prefix_ignoring_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let mut rest = text.char_indices();
    for wanted in prefix.chars() {
        let (_, found) = rest.next()?;
        let same = found == wanted || found.to_lowercase().eq(wanted.to_lowercase());
        if !same {
            return None;
        }
    }
    Some(rest.next().map_or("", |(index, _)| &text[index..]))
}

/// The characters to type after the caret, from the model's finished sentence. `None` when
/// the answer doesn't start with what was typed or adds nothing.
pub fn continuation(text_before_caret: &str, current: &str, reply: &str) -> Option<String> {
    let reply = first_line(reply);
    let typed = current.trim_end();
    let rest = strip_prefix_ignoring_case(reply, typed)?;
    let mut rest = if current.len() > typed.len() {
        rest.trim_start()
    } else {
        rest
    };
    // Only the rest of this sentence.
    if let Some(end) = rest
        .char_indices()
        .find(|(index, character)| {
            matches!(character, '.' | '!' | '?' | '\u{0964}')
                && rest[index + character.len_utf8()..].starts_with(' ')
        })
        .map(|(index, character)| index + character.len_utf8())
    {
        rest = &rest[..end];
    }
    if rest.trim().is_empty() || !rest.chars().any(char::is_alphanumeric) {
        return None;
    }
    let mut words: Vec<&str> = rest.split_inclusive(' ').collect();
    words.truncate(MAX_FINISH_WORDS);
    let mut insertion: String = words.concat().trim_end().to_string();
    if rest.starts_with(' ') && text_before_caret.ends_with(char::is_whitespace) {
        insertion = insertion.trim_start().to_string();
    }
    let needs_space = !insertion.starts_with(char::is_whitespace)
        && typed.is_empty()
        && text_before_caret
            .chars()
            .next_back()
            .is_some_and(|character| !character.is_whitespace());
    if needs_space {
        insertion.insert(0, ' ');
    }
    Some(insertion)
}

/// Whether to offer the rest of the sentence without being asked: an unfinished English
/// sentence with a few words, or the start of the next one after a sentence. Links, code and
/// commands are left alone.
pub fn worth_finishing(text_before_caret: &str) -> bool {
    let (earlier, current) = split_for_finish(text_before_caret);
    let prose = |text: &str| {
        let words: Vec<&str> = text.split_whitespace().collect();
        words.len() >= MIN_WORDS_TO_OFFER && looks_like_english_prose(text, &words)
    };
    if current.trim().is_empty() {
        let last = earlier[sentence_start(&earlier)..].trim();
        return !text_before_caret.ends_with('\n') && prose(last);
    }
    !current.trim_end().ends_with(['.', '!', '?', '\u{0964}']) && prose(&current)
}

/// Whether `next` was already written in `earlier`, case and punctuation aside.
fn repeats(earlier: &str, next: &str) -> bool {
    let next = plain_words(next);
    plain_words(earlier)
        .windows(next.len().max(1))
        .any(|words| words == next)
}

/// Asks the model to finish the sentence before the caret. With `wait_for_load` (the owner
/// asked for it) it waits for the model to load.
pub fn finish(text_before_caret: &str, wait_for_load: bool) -> Result<Option<String>, QuickError> {
    let (earlier, current) = split_for_finish(text_before_caret);
    if earlier.trim().is_empty() && current.trim().is_empty() {
        return Ok(None);
    }
    let (system, request) = if current.trim().is_empty() {
        (NEXT_SYSTEM, format!("Written so far: {earlier}"))
    } else {
        let before = if earlier.trim().is_empty() {
            "(none)"
        } else {
            earlier.as_str()
        };
        (
            FINISH_SYSTEM,
            format!(
                "Text before: {before}\nUnfinished sentence: {}",
                current.trim_end()
            ),
        )
    };
    let messages = vec![
        serde_json::json!({"role": "system", "content": system}),
        serde_json::json!({"role": "user", "content": request}),
    ];
    let tokens = polish::estimated_tokens(&current);
    let reply = polish::quick_chat(messages, tokens + 64, Duration::from_secs(8), wait_for_load)?;
    Ok(continuation(text_before_caret, &current, &reply)
        .filter(|next| !(current.trim().is_empty() && repeats(&earlier, next))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentence(text: &str, trailing: &str) -> Option<Sentence> {
        Some(Sentence {
            text: text.into(),
            trailing: trailing.into(),
        })
    }

    #[test]
    fn the_sentence_before_the_caret_is_found() {
        assert_eq!(
            sentence_before_caret("Hi Anika. I has two question for you. "),
            sentence("I has two question for you.", " ")
        );
        assert_eq!(
            sentence_before_caret("Thanks!\nshe go to the office every day"),
            sentence("she go to the office every day", "")
        );
        // The version number keeps its dots.
        assert_eq!(
            sentence_before_caret("We shipped version 1.2.0 today"),
            sentence("We shipped version 1.2.0 today", "")
        );
    }

    #[test]
    fn text_that_is_not_a_sentence_is_left_alone() {
        assert_eq!(sentence_before_caret("ok sure"), None);
        assert_eq!(
            sentence_before_caret("see https://example.com for the file"),
            None
        );
        assert_eq!(sentence_before_caret("let total = items.len() + 1;"), None);
        assert_eq!(sentence_before_caret("আমি আজ অফিসে যাব না"), None);
        assert_eq!(sentence_before_caret("I has two question for you.\n"), None);
        assert_eq!(
            sentence_before_caret("Email anika@example.com about it"),
            None
        );
    }

    #[test]
    fn a_real_fix_is_offered() {
        assert_eq!(
            accept_fix(
                "I has two question for you.",
                "I have two questions for you."
            ),
            Some("I have two questions for you.".into())
        );
        assert_eq!(
            accept_fix("She go to office", "\"She goes to the office.\""),
            Some("She goes to the office".into())
        );
    }

    #[test]
    fn the_owners_style_is_kept() {
        // Only a capital or a full stop added: nothing to offer.
        assert_eq!(
            accept_fix("yeah sounds good to me", "Yeah, sounds good to me."),
            None
        );
        // A lowercase start stays lowercase.
        assert_eq!(
            accept_fix("she go to the office", "She goes to the office."),
            Some("she goes to the office".into())
        );
        assert_eq!(
            accept_fix("i has a question", "I have a question."),
            Some("I have a question".into())
        );
    }

    #[test]
    fn an_answer_that_changes_the_meaning_is_refused() {
        assert_eq!(
            accept_fix("I don't agree with this plan.", "I agree with this plan."),
            None
        );
        assert_eq!(
            accept_fix(
                "The client have approve it.",
                "The client has approved it, and we can now move on to the next part of the project."
            ),
            None
        );
        assert_eq!(accept_fix("He don't know the answer.", ""), None);
    }

    #[test]
    fn the_sentence_to_finish_is_split_from_the_text_before() {
        assert_eq!(
            split_for_finish("Thanks for the call. Please send me the rep"),
            (
                "Thanks for the call.".into(),
                "Please send me the rep".into()
            )
        );
        assert_eq!(
            split_for_finish("Thanks for the call. "),
            ("Thanks for the call.".into(), String::new())
        );
    }

    #[test]
    fn only_the_new_words_are_typed() {
        let text = "Thanks for the call. Please send me the rep";
        assert_eq!(
            continuation(
                text,
                "Please send me the rep",
                "Please send me the report when it's ready."
            ),
            Some("ort when it's ready.".into())
        );
        let text = "Please send me the ";
        assert_eq!(
            continuation(
                text,
                "Please send me the ",
                "please send me the report today. Thanks!"
            ),
            Some("report today.".into())
        );
        // After a full stop the next sentence starts with a space.
        assert_eq!(
            continuation("Thanks for the call.", "", "Talk to you soon."),
            Some(" Talk to you soon.".into())
        );
        // An answer that rewrote the typed words is refused.
        assert_eq!(
            continuation(
                "Pls send the rep",
                "Pls send the rep",
                "Please send the report."
            ),
            None
        );
        assert_eq!(continuation("Send it", "Send it", "Send it"), None);
    }

    #[test]
    fn only_unfinished_sentences_are_finished_unasked() {
        assert!(worth_finishing("I think we should"));
        assert!(worth_finishing("Thanks for the call. "));
        assert!(!worth_finishing("Thanks for the call."));
        assert!(!worth_finishing("Hi"));
        assert!(!worth_finishing("Thanks for the call today.\n"));
        assert!(!worth_finishing("let total = items.len()"));
        assert!(!worth_finishing("open https://example.com and then"));
        assert!(!worth_finishing("আমি আজ অফিসে যাব"));
        assert!(!worth_finishing(""));
    }

    #[test]
    fn a_sentence_already_written_is_not_the_next_one() {
        let earlier = "Hi Anika. Thanks for sending the files over.";
        assert!(repeats(earlier, "thanks for sending the files over"));
        assert!(!repeats(earlier, "I'll look at them today."));
    }

    /// Runs the grammar check and sentence finishing on the AI polish model, through the
    /// same code the app uses. Needs the model downloaded and
    /// `HELLO_POLISH_SERVER=/Applications/Hello.app/Contents/MacOS/hello-polish`.
    #[test]
    #[ignore = "needs the AI polish model"]
    fn replays_grammar_and_finishing_on_the_model() {
        let mut settings = crate::polish::settings();
        settings.enabled = true;
        crate::polish::apply_settings(settings);
        assert!(
            crate::polish::ready(),
            "the AI polish model isn't available"
        );
        let ask = |sentence: &str| loop {
            match check(sentence) {
                Err(QuickError::Loading) => std::thread::sleep(Duration::from_millis(200)),
                Err(QuickError::Failed(reason)) => panic!("{reason}"),
                Err(QuickError::Unavailable) => panic!("unavailable"),
                Ok(found) => break found,
            }
        };
        let wrong = [
            "She go to the office every day.",
            "I has two question for you.",
            "Please let me know if you needs anything.",
            "i am agree with this plan",
            "We need to discuss about the budget",
            "Do you knows where is the file?",
        ];
        let right = [
            "Please send the report before Friday.",
            "yeah sounds good to me",
            "Not sure yet, will check and get back to you",
            "I'll call you when I get home.",
        ];
        let mut times = Vec::new();
        for sentence in wrong.iter().chain(&right) {
            let started = std::time::Instant::now();
            let found = ask(sentence);
            times.push(started.elapsed().as_millis());
            println!("CHECK {sentence:?} => {found:?}");
            assert_eq!(found.is_some(), wrong.contains(sentence), "{sentence}");
        }
        times.sort_unstable();
        println!("grammar median {} ms", times[times.len() / 2]);
        for text in [
            "Thanks for the call today. Please send me the rep",
            "I looked at the new design and I think the colors ",
            "Hi Anika, quick question about the invoice. Could you",
            "Thanks for sending the files over. ",
            "Hi Anika, I looked at the draft today. The first page looks great. ",
            "I think",
            "I was thinking we should move the meeting because",
            "can you please check why the website is not",
            "We finished the first part of the project. Now we need to",
            "The way it looks right now is not good, I want it to",
        ] {
            let started = std::time::Instant::now();
            let found = finish(text, true).unwrap();
            println!(
                "FINISH {text:?} + {found:?} ({} ms)",
                started.elapsed().as_millis()
            );
            assert!(found.is_some(), "{text}");
        }
    }
}
