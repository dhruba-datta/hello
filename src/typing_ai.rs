//! The AI parts of typing help, with the AI polish model on this Mac: a grammar check of
//! the sentence before the cursor, and finishing the sentence being typed.
//!
//! Measured on an M4 with Qwen3 4B: the grammar prompt found all 35 test mistakes and changed
//! none of 23 correct sentences (case and punctuation aside), median 0.28 s.
//!
//! Finishing isn't a question to the model: it simply writes on from the owner's text, after
//! some of their own sentences, and the words show as they come. On 70 sentences from History
//! the first word was right 23 times (17 without their own sentences) and came after 45 ms;
//! asking for the whole sentence took 570 ms.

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

/// The fewest and most words a checked sentence has.
const MIN_WORDS: usize = 3;
const MAX_WORDS: usize = 40;
/// Longest sentence checked, in characters: a fix deletes back one key press a character.
pub const MAX_SENTENCE_CHARS: usize = 240;
const MAX_FINISH_WORDS: usize = 24;
/// Enough for that many words.
const FINISH_TOKENS: usize = 34;
/// How much of the owner's own writing shows the model how they write.
const OWN_WRITING_CHARS: usize = 1_500;
/// Text before the caret is cut at a sentence once it is longer than this.
const CONTEXT_CHARS: usize = 1_300;
/// With fewer sentences of their own, these stand in.
const FEW_SENTENCES: usize = 5;
const PLAIN_SENTENCES: &str = "Hi, how are you? Hope you had a good weekend.
Can you please send me the latest version when you get a chance?
Thanks, that works for me. I'll check it today and let you know.
I think we should keep it simple for now and improve it later.
";
/// Words typed before Hello offers to finish a sentence by itself.
const MIN_WORDS_TO_OFFER: usize = 1;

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
    let earlier = text[..start].trim_end().to_string();
    (earlier, current)
}

/// The owner's own sentences for the model to write like, oldest first, from their dictations
/// (newest first). Only everyday ones, in words they use all the time (`common`) and without
/// names or numbers: with any sentence, the model repeated what was last dictated, word for
/// word, in other texts.
pub fn own_writing<'a>(
    dictations: impl Iterator<Item = &'a str>,
    common: &dyn Fn(&str) -> bool,
) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut chosen: Vec<&str> = Vec::new();
    let mut length = 0;
    'all: for text in dictations {
        for sentence in sentences(text).into_iter().rev() {
            let words: Vec<&str> = sentence.split_whitespace().collect();
            if !(4..=30).contains(&words.len())
                || sentence.contains(|character: char| character.is_numeric())
                || !looks_like_english_prose(sentence, &words)
                || words.iter().skip(1).any(|word| is_name(word))
                || !plain_words(sentence).iter().all(|word| common(word))
                || !seen.insert(plain_words(sentence))
            {
                continue;
            }
            length += sentence.len() + 1;
            if length > OWN_WRITING_CHARS {
                break 'all;
            }
            chosen.push(sentence);
        }
    }
    let own: String = chosen
        .iter()
        .rev()
        .flat_map(|sentence| [*sentence, "\n"])
        .collect();
    if chosen.len() < FEW_SENTENCES {
        format!("{PLAIN_SENTENCES}{own}")
    } else {
        own
    }
}

/// A capital inside a sentence, "I" and "I'm" aside.
fn is_name(word: &str) -> bool {
    let word = word.trim_start_matches(|character: char| !character.is_alphanumeric());
    word.starts_with(char::is_uppercase)
        && !word
            .strip_prefix('I')
            .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}

fn sentences(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut rest = line;
        while let Some(end) = sentence_end(rest) {
            found.push(rest[..end].trim());
            rest = &rest[end..];
        }
        found.push(rest.trim());
    }
    found.retain(|sentence| !sentence.is_empty());
    found
}

/// Where the first sentence of `text` ends: after its mark, when a space follows.
fn sentence_end(text: &str) -> Option<usize> {
    text.char_indices()
        .map(|(index, character)| (index + character.len_utf8(), character))
        .find(|(end, character)| {
            matches!(character, '.' | '!' | '?' | '\u{0964}')
                && text[*end..].starts_with(char::is_whitespace)
        })
        .map(|(end, _)| end)
}

/// The end of the text before the caret that goes to the model. Cut at a sentence, so it
/// keeps the same start while a sentence is typed and the model only reads what is new.
fn recent_text(text: &str) -> &str {
    let mut rest = text;
    while rest.chars().count() > CONTEXT_CHARS {
        match sentence_end(rest) {
            Some(end) if end < rest.trim_end().len() => rest = &rest[end..],
            _ => break,
        }
    }
    rest.trim_start()
}

/// `text` split before its last word, which may be half typed: the model writes that word
/// again, held to the typed letters, so "rep" becomes "report" and not "rep lying". After a
/// space only the space is held.
fn split_last_word(text: &str) -> (&str, &str) {
    let body = text.trim_end();
    if body.len() < text.len() {
        return (body, " ");
    }
    let start = body
        .char_indices()
        .rev()
        .find(|(_, character)| character.is_whitespace())
        .map_or(0, |(index, _)| index);
    body.split_at(start)
}

/// The part of the model's text to offer. While it is still writing (`done` is false), only
/// whole words. Ends with the sentence.
fn offered(written: &str, held: &str, done: bool) -> Option<String> {
    let mut rest = written.strip_prefix(held)?;
    rest = rest.split('\n').next().unwrap_or("");
    let ends = sentence_end(rest);
    if let Some(end) = ends {
        rest = &rest[..end];
    } else if !done {
        rest = &rest[..rest.rfind(' ')?];
    }
    let words: Vec<&str> = rest.split_inclusive(' ').collect();
    let kept: String = words[..words.len().min(MAX_FINISH_WORDS)].concat();
    let kept = kept.trim_end();
    kept.chars()
        .any(char::is_alphanumeric)
        .then(|| kept.to_string())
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

/// Writes on from the text before the caret to the end of the sentence. `on_part` gets the
/// words so far while they come, and returns false when they are no longer wanted. With
/// `wait_for_load` (the owner asked for it) it waits for the model to load.
pub fn finish(
    own_writing: &str,
    text_before_caret: &str,
    wait_for_load: bool,
    on_part: &mut dyn FnMut(&str) -> bool,
) -> Result<Option<String>, QuickError> {
    let text = recent_text(text_before_caret);
    if text.trim().is_empty() {
        return Ok(None);
    }
    let (earlier, current) = split_for_finish(text);
    let next_sentence = current.trim().is_empty();
    let fresh = |part: &String| !next_sentence || !repeats(&earlier, part);
    let (head, held) = split_last_word(text);
    let escaped = held.replace('\\', "\\\\").replace('"', "\\\"");
    let grammar = format!("root ::= \"{escaped}\" [^\\n]*");
    let mut written = String::new();
    let mut wanted = true;
    let ended = polish::quick_continue(
        &format!("{own_writing}\n{head}"),
        &grammar,
        FINISH_TOKENS + polish::estimated_tokens(held),
        Duration::from_secs(6),
        wait_for_load,
        &mut |so_far| {
            written = so_far.to_string();
            if let Some(part) = offered(so_far, held, false).filter(fresh) {
                wanted = on_part(&part);
            }
            let sentence_done = so_far
                .strip_prefix(held)
                .is_some_and(|rest| sentence_end(rest).is_some());
            wanted && !sentence_done
        },
    )?;
    if !wanted {
        return Ok(None);
    }
    Ok(offered(&written, held, ended).filter(fresh))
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
    fn a_half_typed_word_is_written_again() {
        assert_eq!(split_last_word("send me the rep"), ("send me the", " rep"));
        assert_eq!(split_last_word("send me the "), ("send me the", " "));
        assert_eq!(split_last_word("Hi"), ("", "Hi"));
    }

    #[test]
    fn whole_words_are_offered_while_they_come() {
        assert_eq!(offered(" rep", " rep", false), None);
        assert_eq!(offered(" report wh", " rep", false), Some("ort".into()));
        assert_eq!(
            offered(" report when it's ready. Th", " rep", false),
            Some("ort when it's ready.".into())
        );
        assert_eq!(offered(" the", " ", true), Some("the".into()));
        assert_eq!(offered(" send", " send", true), None);
        // Stopped by the length: the last word may be cut off.
        assert_eq!(offered(" to the off", " to", false), Some(" the".into()));
    }

    #[test]
    fn own_writing_is_plain_sentences_oldest_first() {
        let newest = "Can you send me the file today? My code is 4821 for the door. It is a secret plan of ours.";
        let older = "I think this looks good to me. ok sure";
        let own = own_writing(
            [newest, older, older, "I asked Anika about it today."].into_iter(),
            &|word| word != "secret",
        );
        assert!(own.starts_with(PLAIN_SENTENCES));
        assert!(own.ends_with("I think this looks good to me.\nCan you send me the file today?\n"));
        assert!(!own.contains("4821") && !own.contains("secret") && !own.contains("Anika"));
        let many: Vec<String> = ["red", "blue", "green", "black", "white", "brown"]
            .map(|color| format!("I like the {color} one more."))
            .to_vec();
        assert!(!own_writing(many.iter().map(String::as_str), &|_| true).contains("weekend"));
    }

    #[test]
    fn long_text_is_cut_at_a_sentence() {
        let text = format!("{}The end of it", "This is one sentence. ".repeat(100));
        let cut = recent_text(&text);
        assert!(cut.starts_with("This is one") && cut.ends_with("The end of it"));
        assert!(cut.chars().count() <= CONTEXT_CHARS);
        // One more letter keeps the start.
        assert!(recent_text(&format!("{text}s")).starts_with(cut));
    }

    #[test]
    fn only_unfinished_sentences_are_finished_unasked() {
        assert!(worth_finishing("I think we should"));
        assert!(worth_finishing("Thanks for the call. "));
        assert!(!worth_finishing("Thanks for the call."));
        assert!(worth_finishing("Hi"));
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
            let mut first = None;
            let found = finish(PLAIN_SENTENCES, text, true, &mut |_| {
                first.get_or_insert(started.elapsed().as_millis());
                true
            })
            .unwrap();
            println!(
                "FINISH {text:?} + {found:?} (first words {first:?} ms, all {} ms)",
                started.elapsed().as_millis()
            );
            assert!(found.is_some(), "{text}");
        }
    }
}
