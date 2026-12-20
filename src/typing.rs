//! Hello Type: suggestions while typing, in any app, learned from the owner's own writing.
//!
//! The keyboard tap (`suppression.rs`) reports key presses here. After a short pause the
//! worker reads the focused text field through Accessibility, learns the words that were
//! completed since the last look, and asks the model (`typing_model.rs`) for what comes
//! next. The main loop shows the answer in a small overlay at the caret
//! (`typing_overlay.rs`); Tab, swallowed by the tap while a suggestion shows, types it.
//!
//! With the AI polish model, the same worker checks the grammar of the sentence before the
//! caret after a pause and finishes the sentence on ⌥Tab (`typing_ai.rs`); Tab uses either.
//!
//! Nothing here leaves the Mac. Password fields and secure input are never read, and
//! Hello's own window is skipped.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use color_eyre::eyre::{Result, eyre};
use serde::{Deserialize, Serialize};

use crate::accessibility::{self, ScreenRect};
use crate::history::History;
use crate::polish::QuickError;
use crate::typing_ai::{self, Sentence};
use crate::typing_model::{self, SENTENCE_START, Suggestion, TypingModel};

const TAB_KEY_CODE: u16 = 48;
const ESCAPE_KEY_CODE: u16 = 53;
const COMMAND_FLAG: u64 = 1 << 20;
const CONTROL_FLAG: u64 = 1 << 18;
const OPTION_FLAG: u64 = 1 << 19;
/// How long after the last key press the field is read.
const LOOK_DELAY: Duration = Duration::from_millis(160);
/// How long a pause in typing is before the sentence before the caret is checked.
const GRAMMAR_PAUSE: Duration = Duration::from_millis(900);
/// How long a short message ("Turn on AI polish…") stays.
const NOTE_TIME: Duration = Duration::from_millis(2_500);
/// Checked sentences remembered, so a pause doesn't ask the model again.
const CHECKED_LIMIT: usize = 300;
/// Characters read before the caret.
const TEXT_LIMIT: usize = 1500;
/// The end of the learned text kept to find where new text starts next time.
const TAIL_CHARS: usize = 80;
const SAVE_INTERVAL: Duration = Duration::from_secs(20);
const HISTORY_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct TypingSettings {
    /// Suggest while typing (and learn, unless `learn_from_typing` is off).
    pub enabled: bool,
    /// Learn from what the owner types; off means dictations only.
    pub learn_from_typing: bool,
    /// Check the grammar of the sentence before the caret with the AI polish model.
    pub check_grammar: bool,
    /// Finish the sentence with the AI polish model on ⌥Tab.
    pub finish_sentence: bool,
}

impl Default for TypingSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            learn_from_typing: true,
            check_grammar: false,
            finish_sentence: false,
        }
    }
}

/// What the Typing page shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TypingStats {
    pub words: usize,
    pub sentences: u64,
    pub accepted: u64,
    pub last_learned_ms: u64,
}

static ENABLED: AtomicBool = AtomicBool::new(false);
static LEARN: AtomicBool = AtomicBool::new(true);
static GRAMMAR: AtomicBool = AtomicBool::new(false);
static FINISH: AtomicBool = AtomicBool::new(false);
/// A suggestion is on screen, so Tab belongs to Hello.
static SHOWING: AtomicBool = AtomicBool::new(false);
/// The key-up of a swallowed Tab must be swallowed too.
static SWALLOW_TAB_UP: AtomicBool = AtomicBool::new(false);
/// Logged once, so the log shows whether key events reach Hello Type at all.
static SEEN_KEY: AtomicBool = AtomicBool::new(false);
static KEYS: OnceLock<SyncSender<Key>> = OnceLock::new();
static STATS: Mutex<TypingStats> = Mutex::new(TypingStats {
    words: 0,
    sentences: 0,
    accepted: 0,
    last_learned_ms: 0,
});

pub fn apply_settings(settings: &TypingSettings) {
    ENABLED.store(settings.enabled, Ordering::Relaxed);
    LEARN.store(settings.learn_from_typing, Ordering::Relaxed);
    GRAMMAR.store(settings.check_grammar, Ordering::Relaxed);
    FINISH.store(settings.finish_sentence, Ordering::Relaxed);
    if !active() {
        SHOWING.store(false, Ordering::Relaxed);
    }
}

/// Word suggestions are on.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn grammar_on() -> bool {
    GRAMMAR.load(Ordering::Relaxed)
}

fn finish_on() -> bool {
    FINISH.load(Ordering::Relaxed)
}

/// Any typing help is on, so key presses are watched.
fn active() -> bool {
    enabled() || grammar_on() || finish_on()
}

pub fn stats() -> TypingStats {
    *STATS.lock().unwrap_or_else(|error| error.into_inner())
}

/// Asks the worker to forget everything it learned (the file goes to the Trash).
pub fn forget() {
    let _ = KEYS.get().map(|keys| keys.try_send(Key::Forget));
}

pub enum KeyDecision {
    Pass,
    Swallow,
}

enum Key {
    Press {
        code: u16,
        flags: u64,
    },
    Accept,
    Forget,
    /// ⌥Tab: finish the sentence.
    Finish,
    /// A grammar check came back.
    Checked {
        generation: u64,
        sentence: Sentence,
        result: Result<Option<String>, QuickError>,
    },
    /// A finished sentence came back.
    Finished {
        generation: u64,
        result: Result<Option<String>, QuickError>,
    },
}

/// Called on the event-tap thread for every physical key event. Never blocks.
pub fn observe_key(code: u16, down: bool, flags: u64) -> KeyDecision {
    if !active() {
        return KeyDecision::Pass;
    }
    let plain = flags & (COMMAND_FLAG | CONTROL_FLAG | OPTION_FLAG) == 0;
    let option_only = flags & (COMMAND_FLAG | CONTROL_FLAG | OPTION_FLAG) == OPTION_FLAG;
    if code == TAB_KEY_CODE {
        if !down && SWALLOW_TAB_UP.swap(false, Ordering::AcqRel) {
            return KeyDecision::Swallow;
        }
        if down && plain && SHOWING.load(Ordering::Acquire) {
            SWALLOW_TAB_UP.store(true, Ordering::Release);
            send(Key::Accept);
            return KeyDecision::Swallow;
        }
        if down && option_only && finish_on() {
            SWALLOW_TAB_UP.store(true, Ordering::Release);
            send(Key::Finish);
            return KeyDecision::Swallow;
        }
    }
    if down {
        if !SEEN_KEY.swap(true, Ordering::Relaxed) {
            tracing::info!("Hello Type sees key presses");
        }
        send(Key::Press { code, flags });
    }
    KeyDecision::Pass
}

fn send(key: Key) {
    if let Some(keys) = KEYS.get() {
        let _ = keys.try_send(key);
    }
}

/// What a shown suggestion is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestionKind {
    /// The next words, from the owner's own writing.
    Next,
    /// The sentence before the caret with its grammar fixed.
    Fix,
    /// The rest of the sentence, written by the AI.
    Finish,
    /// A short message, not a suggestion: Tab does nothing.
    Note,
}

/// What the main loop draws.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayCommand {
    Show {
        text: String,
        caret: Option<ScreenRect>,
        kind: SuggestionKind,
    },
    Hide,
}

/// Starts the worker thread; the receiver carries overlay commands for the main loop.
pub fn start(history: Option<History>) -> Receiver<OverlayCommand> {
    let (keys, key_receiver) = mpsc::sync_channel(256);
    let _ = KEYS.set(keys);
    let (overlay, overlay_receiver) = mpsc::sync_channel(16);
    std::thread::Builder::new()
        .name("hello-type".into())
        .spawn(move || Worker::new(history, overlay).run(key_receiver))
        .expect("could not start the Hello Type worker");
    overlay_receiver
}

fn model_path() -> Result<PathBuf> {
    Ok(crate::app_paths::support_dir()?.join("typing-model.json"))
}

/// The text field being typed in, and how much of it has been learned.
struct Session {
    pid: i32,
    element: usize,
    /// The end of the text learned so far; new text starts after it.
    learned_tail: String,
    /// The last learned tokens, the context for the next ones.
    context: Vec<String>,
}

/// What Tab does with the suggestion on screen.
enum Current {
    /// Types these characters at the caret.
    Insert(String),
    /// Replaces `sentence` before the caret with `fixed`.
    Fix { sentence: Sentence, fixed: String },
}

struct Worker {
    model: TypingModel,
    path: Option<PathBuf>,
    history: Option<History>,
    overlay: SyncSender<OverlayCommand>,
    session: Option<Session>,
    current: Option<Current>,
    look_at: Option<Instant>,
    last_save: Instant,
    last_history: Option<Instant>,
    /// Counts key presses, so an answer from the model that arrives after more typing is
    /// dropped.
    generation: u64,
    grammar_at: Option<Instant>,
    /// A request to the model is running.
    asking: bool,
    /// Sentences already checked, and the fix for each (`None`: fine).
    checked: HashMap<String, Option<String>>,
    /// When a short message goes away.
    note_until: Option<Instant>,
}

impl Worker {
    fn new(history: Option<History>, overlay: SyncSender<OverlayCommand>) -> Self {
        let path = match model_path() {
            Ok(path) => Some(path),
            Err(error) => {
                tracing::warn!(%error, "Hello Type has nowhere to keep its model");
                None
            }
        };
        let model = path
            .as_ref()
            .map(|path| match TypingModel::load(path) {
                Ok(model) => model,
                Err(error) => {
                    tracing::warn!(%error, "could not load the typing model; starting fresh");
                    TypingModel::default()
                }
            })
            .unwrap_or_default();
        let worker = Self {
            model,
            path,
            history,
            overlay,
            session: None,
            current: None,
            look_at: None,
            last_save: Instant::now(),
            last_history: None,
            generation: 0,
            grammar_at: None,
            asking: false,
            checked: HashMap::new(),
            note_until: None,
        };
        worker.publish_stats();
        worker
    }

    fn run(mut self, keys: Receiver<Key>) {
        loop {
            match keys.recv_timeout(Duration::from_millis(40)) {
                Ok(Key::Press { code, flags }) => self.key_pressed(code, flags),
                Ok(Key::Accept) => self.accept(),
                Ok(Key::Forget) => self.forget(),
                Ok(Key::Finish) => self.finish(),
                Ok(Key::Checked {
                    generation,
                    sentence,
                    result,
                }) => self.checked(generation, sentence, result),
                Ok(Key::Finished { generation, result }) => self.finished(generation, result),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if self.look_at.is_some_and(|at| Instant::now() >= at) {
                self.look_at = None;
                if enabled() {
                    self.look();
                }
            }
            if self.grammar_at.is_some_and(|at| Instant::now() >= at) {
                self.grammar_at = None;
                if grammar_on() {
                    self.check_grammar();
                }
            }
            if self.note_until.is_some_and(|at| Instant::now() >= at) {
                self.note_until = None;
                self.hide();
            }
            if !active() && (self.current.is_some() || self.note_until.is_some()) {
                self.note_until = None;
                self.hide();
            }
            // Off means off: nothing is learned, from typing or dictations. Turning it on
            // learns from the dictations still in History.
            if enabled()
                && self
                    .last_history
                    .is_none_or(|at| at.elapsed() >= HISTORY_INTERVAL)
            {
                self.last_history = Some(Instant::now());
                self.learn_history();
            }
            if self.model.is_dirty() && self.last_save.elapsed() >= SAVE_INTERVAL {
                self.save();
            }
        }
        self.save();
    }

    fn key_pressed(&mut self, code: u16, flags: u64) {
        self.generation += 1;
        self.note_until = None;
        self.hide();
        let shortcut = flags & (COMMAND_FLAG | CONTROL_FLAG) != 0;
        if shortcut || code == ESCAPE_KEY_CODE {
            self.look_at = None;
            self.grammar_at = None;
        } else {
            self.look_at = enabled().then(|| Instant::now() + LOOK_DELAY);
            self.grammar_at = grammar_on().then(|| Instant::now() + GRAMMAR_PAUSE);
        }
    }

    fn accept(&mut self) {
        self.generation += 1;
        let Some(current) = self.current.take() else {
            SHOWING.store(false, Ordering::Release);
            return;
        };
        SHOWING.store(false, Ordering::Release);
        let _ = self.overlay.try_send(OverlayCommand::Hide);
        // The typed words are learned from the field on the next look, like any typing.
        self.look_at = None;
        self.grammar_at = None;
        match current {
            Current::Insert(insertion) => {
                if let Err(error) = crate::keyboard::type_text(&insertion) {
                    tracing::warn!(%error, "could not type the accepted suggestion");
                    return;
                }
                tracing::debug!(
                    chars = insertion.chars().count(),
                    "Hello Type suggestion accepted"
                );
                self.model.note_accepted();
                self.publish_stats();
            }
            Current::Fix { sentence, fixed } => self.apply_fix(&sentence, &fixed),
        }
    }

    /// Replaces the sentence before the caret with its fix: deletes back to the first
    /// changed character and types the rest. Only while the field still ends with it.
    fn apply_fix(&mut self, sentence: &Sentence, fixed: &str) {
        let still_there = accessibility::focused_text(TEXT_LIMIT)
            .filter(|focused| !focused.secure)
            .and_then(|focused| typing_ai::sentence_before_caret(&focused.text_before_caret))
            .is_some_and(|now| now == *sentence);
        if !still_there {
            tracing::info!("grammar fix not applied: the sentence changed");
            return;
        }
        let (delete, insert) = fix_keystrokes(sentence, fixed);
        let Ok(delete) = u8::try_from(delete) else {
            return;
        };
        let typed = crate::keyboard::post_repeated_shortcut(
            crate::keyboard::Key::Backspace,
            crate::keyboard::Modifiers::NONE,
            delete,
        )
        .and_then(|()| crate::keyboard::type_text(&insert));
        match typed {
            Ok(()) => {
                tracing::info!(deleted = delete, "grammar fix applied");
                self.checked.insert(fixed.to_string(), None);
            }
            Err(error) => tracing::warn!(%error, "could not type the grammar fix"),
        }
    }

    /// Reads the sentence before the caret and asks the model about it, or shows the fix
    /// it already found.
    fn check_grammar(&mut self) {
        if crate::suppression::secure_input_enabled() || !crate::polish::ready() {
            return;
        }
        let Some(focused) = accessibility::focused_text(TEXT_LIMIT) else {
            return;
        };
        if focused.secure || focused.pid == std::process::id() as i32 {
            return;
        }
        let Some(sentence) = typing_ai::sentence_before_caret(&focused.text_before_caret) else {
            return;
        };
        if let Some(found) = self.checked.get(&sentence.text) {
            if let Some(fixed) = found.clone() {
                self.show_fix(sentence, fixed, focused.caret);
            }
            return;
        }
        if self.asking {
            self.grammar_at = Some(Instant::now() + Duration::from_millis(300));
            return;
        }
        self.asking = true;
        let generation = self.generation;
        std::thread::spawn(move || {
            let result = typing_ai::check(&sentence.text);
            send(Key::Checked {
                generation,
                sentence,
                result,
            });
        });
    }

    fn checked(
        &mut self,
        generation: u64,
        sentence: Sentence,
        result: Result<Option<String>, QuickError>,
    ) {
        self.asking = false;
        let found = match result {
            Ok(found) => found,
            // The model is loading for the next pause; nothing is remembered.
            Err(QuickError::Loading | QuickError::Unavailable) => return,
            Err(QuickError::Failed(reason)) => {
                tracing::warn!(%reason, "grammar check failed");
                return;
            }
        };
        tracing::debug!(found = found.is_some(), "grammar checked");
        if self.checked.len() >= CHECKED_LIMIT {
            self.checked.clear();
        }
        self.checked.insert(sentence.text.clone(), found.clone());
        let Some(fixed) = found else {
            return;
        };
        if generation != self.generation {
            return;
        }
        let caret = accessibility::focused_text(TEXT_LIMIT)
            .filter(|focused| {
                typing_ai::sentence_before_caret(&focused.text_before_caret).as_ref()
                    == Some(&sentence)
            })
            .map(|focused| focused.caret);
        if let Some(caret) = caret {
            self.show_fix(sentence, fixed, caret);
        }
    }

    fn show_fix(&mut self, sentence: Sentence, fixed: String, caret: Option<ScreenRect>) {
        self.note_until = None;
        self.current = Some(Current::Fix {
            sentence,
            fixed: fixed.clone(),
        });
        SHOWING.store(true, Ordering::Release);
        let _ = self.overlay.try_send(OverlayCommand::Show {
            text: fixed,
            caret,
            kind: SuggestionKind::Fix,
        });
    }

    /// ⌥Tab: asks the model for the rest of the sentence before the caret.
    fn finish(&mut self) {
        self.hide();
        self.look_at = None;
        self.grammar_at = None;
        if crate::suppression::secure_input_enabled() || self.asking {
            return;
        }
        let Some(focused) = accessibility::focused_text(TEXT_LIMIT) else {
            self.note("Hello can't read this text field", None);
            return;
        };
        if focused.secure || focused.pid == std::process::id() as i32 {
            return;
        }
        if !crate::polish::ready() {
            self.note(
                "Turn on AI polish in Settings to finish sentences",
                focused.caret,
            );
            return;
        }
        self.note_until = None;
        let _ = self.overlay.try_send(OverlayCommand::Show {
            text: "Writing…".into(),
            caret: focused.caret,
            kind: SuggestionKind::Note,
        });
        self.asking = true;
        let generation = self.generation;
        let text = focused.text_before_caret;
        std::thread::spawn(move || {
            let result = typing_ai::finish(&text);
            send(Key::Finished { generation, result });
        });
    }

    fn finished(&mut self, generation: u64, result: Result<Option<String>, QuickError>) {
        self.asking = false;
        if generation != self.generation {
            return;
        }
        let caret = accessibility::focused_text(TEXT_LIMIT).and_then(|focused| focused.caret);
        match result {
            Ok(Some(insertion)) => {
                tracing::debug!(
                    words = insertion.split_whitespace().count(),
                    "sentence finished"
                );
                self.current = Some(Current::Insert(insertion.clone()));
                SHOWING.store(true, Ordering::Release);
                let _ = self.overlay.try_send(OverlayCommand::Show {
                    text: insertion.trim_start().to_string(),
                    caret,
                    kind: SuggestionKind::Finish,
                });
            }
            Ok(None) => self.note("No idea for this sentence", caret),
            Err(QuickError::Unavailable) => {
                self.note("Turn on AI polish in Settings to finish sentences", caret)
            }
            Err(QuickError::Loading) => self.note("The AI is still loading. Try again.", caret),
            Err(QuickError::Failed(reason)) => {
                tracing::warn!(%reason, "finishing the sentence failed");
                self.note("Couldn't finish this sentence", caret);
            }
        }
    }

    fn note(&mut self, text: &str, caret: Option<ScreenRect>) {
        self.current = None;
        SHOWING.store(false, Ordering::Release);
        self.note_until = Some(Instant::now() + NOTE_TIME);
        let _ = self.overlay.try_send(OverlayCommand::Show {
            text: text.to_string(),
            caret,
            kind: SuggestionKind::Note,
        });
    }

    fn hide(&mut self) {
        let note = self.note_until.take().is_some();
        if self.current.take().is_some() || SHOWING.load(Ordering::Acquire) || note {
            SHOWING.store(false, Ordering::Release);
            let _ = self.overlay.try_send(OverlayCommand::Hide);
        }
    }

    /// Reads the focused field: learns what was completed, then suggests what comes next.
    fn look(&mut self) {
        if crate::suppression::secure_input_enabled() {
            self.session = None;
            return;
        }
        let Some(focused) = accessibility::focused_text(TEXT_LIMIT) else {
            if self.session.take().is_some() {
                tracing::debug!("Hello Type: the focused element exposes no text");
            }
            return;
        };
        if focused.secure || focused.pid == std::process::id() as i32 {
            self.session = None;
            return;
        }
        let text = focused.text_before_caret.as_str();
        let complete_end = complete_end(text);
        let complete = &text[..complete_end];
        let switched = self
            .session
            .as_ref()
            .is_none_or(|session| session.pid != focused.pid || session.element != focused.element);
        if switched {
            // Text that was already there is not learned; only what is typed from now on.
            self.session = Some(Session {
                pid: focused.pid,
                element: focused.element,
                learned_tail: tail(complete),
                context: context_tokens(complete),
            });
        } else if LEARN.load(Ordering::Relaxed) && enabled() {
            self.learn_new_text(complete);
        } else if let Some(session) = &mut self.session {
            session.learned_tail = tail(complete);
            session.context = context_tokens(complete);
        }
        self.suggest(text, focused.caret);
    }

    fn learn_new_text(&mut self, complete: &str) {
        let Some(session) = &mut self.session else {
            return;
        };
        let new_part = if session.learned_tail.is_empty() {
            Some(complete)
        } else {
            complete
                .rfind(&session.learned_tail)
                .map(|position| &complete[position + session.learned_tail.len()..])
        };
        let Some(new_part) = new_part else {
            // The text changed under the learned part (deleted or moved); start over
            // from here without counting anything twice.
            session.learned_tail = tail(complete);
            session.context = context_tokens(complete);
            return;
        };
        if new_part.trim().is_empty() {
            return;
        }
        let mut tokens = typing_model::tokens(new_part);
        if !session.context.is_empty()
            && tokens.first().is_some_and(|first| first == SENTENCE_START)
        {
            tokens.remove(0);
        }
        if tokens.is_empty() {
            return;
        }
        self.model
            .learn_tokens(&session.context, &tokens, crate::events::now_ms());
        session.context.extend(tokens);
        let keep = session.context.len().saturating_sub(2);
        session.context.drain(..keep);
        session.learned_tail = tail(complete);
        self.publish_stats();
    }

    fn suggest(&mut self, text: &str, caret: Option<ScreenRect>) {
        let (context, prefix) = typing_model::split_at_caret(text);
        let Some(suggestion) = self.model.predict(&context, &prefix) else {
            self.hide();
            return;
        };
        let insertion = insertion_text(text, &suggestion);
        if insertion.trim().is_empty() {
            self.hide();
            return;
        }
        // Only the size is logged: the words are the owner's own typing.
        tracing::debug!(
            words = insertion.split_whitespace().count(),
            has_caret = caret.is_some(),
            "Hello Type suggestion"
        );
        self.current = Some(Current::Insert(insertion.clone()));
        SHOWING.store(true, Ordering::Release);
        let _ = self.overlay.try_send(OverlayCommand::Show {
            text: insertion,
            caret,
            kind: SuggestionKind::Next,
        });
    }

    /// Dictations are the owner's words too; new ones are learned as they arrive.
    fn learn_history(&mut self) {
        let Some(history) = &self.history else {
            return;
        };
        let watermark = self.model.history_watermark_ms;
        let mut newest = watermark;
        let entries = history.search("");
        for entry in entries.iter().rev() {
            if entry.timestamp_ms <= watermark {
                continue;
            }
            self.model.learn_text(&entry.final_text, entry.timestamp_ms);
            newest = newest.max(entry.timestamp_ms);
        }
        if newest > watermark {
            self.model.history_watermark_ms = newest;
            self.publish_stats();
        }
    }

    fn forget(&mut self) {
        self.hide();
        self.session = None;
        if let Some(path) = &self.path
            && path.exists()
            && let Err(error) = trash_file(path)
        {
            tracing::warn!(%error, "could not move the typing model to the Trash");
        }
        self.model = TypingModel::default();
        // Only what is written from now on is learned, dictations included.
        self.model.history_watermark_ms = crate::events::now_ms();
        self.save();
        self.publish_stats();
        tracing::info!("Hello Type forgot everything it learned");
    }

    fn save(&mut self) {
        self.last_save = Instant::now();
        if let Some(path) = &self.path
            && let Err(error) = self.model.save(path)
        {
            tracing::warn!(%error, "could not save the typing model");
        }
    }

    fn publish_stats(&self) {
        *STATS.lock().unwrap_or_else(|error| error.into_inner()) = TypingStats {
            words: self.model.word_count(),
            sentences: self.model.sentences,
            accepted: self.model.accepted,
            last_learned_ms: self.model.last_learned_ms,
        };
    }
}

/// Where the complete words end: a word still being typed at the caret is left out.
fn complete_end(text: &str) -> usize {
    let last_is_word = text
        .chars()
        .next_back()
        .is_some_and(|character| character.is_alphanumeric() || character == '\'');
    if !last_is_word {
        return text.len();
    }
    text.char_indices()
        .rev()
        .find(|(_, character)| !(character.is_alphanumeric() || *character == '\''))
        .map_or(0, |(index, character)| index + character.len_utf8())
}

fn tail(text: &str) -> String {
    let count = text.chars().count();
    text.chars()
        .skip(count.saturating_sub(TAIL_CHARS))
        .collect()
}

fn context_tokens(text: &str) -> Vec<String> {
    let mut tokens = typing_model::tokens(text);
    let keep = tokens.len().saturating_sub(2);
    tokens.drain(..keep);
    tokens
}

/// The characters to type for a suggestion: a space first when the caret follows a word
/// or punctuation, nothing extra while a started word is being completed.
fn insertion_text(text_before_caret: &str, suggestion: &Suggestion) -> String {
    let insertion = suggestion.insertion();
    let continuing_word = suggestion.typed_prefix_chars > 0;
    let needs_space = !continuing_word
        && text_before_caret
            .chars()
            .next_back()
            .is_some_and(|character| {
                !character.is_whitespace()
                    && !matches!(character, '(' | '[' | '{' | '"' | '\u{201c}')
            });
    if needs_space {
        format!(" {insertion}")
    } else {
        insertion
    }
}

/// The key presses that turn `sentence` (and the spaces after it) into `fixed`: how many
/// characters to delete back, and what to type then. Only the part from the first change on
/// is retyped.
fn fix_keystrokes(sentence: &Sentence, fixed: &str) -> (usize, String) {
    let same = sentence
        .text
        .chars()
        .zip(fixed.chars())
        .take_while(|(left, right)| left == right)
        .count();
    let delete = sentence.text.chars().count() - same + sentence.trailing.chars().count();
    let insert: String = fixed
        .chars()
        .skip(same)
        .chain(sentence.trailing.chars())
        .collect();
    (delete, insert)
}

/// Moves a file to the Trash (Hello never deletes the owner's data outright).
fn trash_file(path: &std::path::Path) -> Result<()> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::NSString;
    let path = NSString::from_str(&path.to_string_lossy());
    let manager_class =
        AnyClass::get(c"NSFileManager").ok_or_else(|| eyre!("NSFileManager is unavailable"))?;
    let url_class = AnyClass::get(c"NSURL").ok_or_else(|| eyre!("NSURL is unavailable"))?;
    let moved: Bool = unsafe {
        let manager: *mut AnyObject = msg_send![manager_class, defaultManager];
        let url: *mut AnyObject = msg_send![url_class, fileURLWithPath: &*path];
        msg_send![
            manager,
            trashItemAtURL: url,
            resultingItemURL: std::ptr::null_mut::<*mut AnyObject>(),
            error: std::ptr::null_mut::<*mut AnyObject>()
        ]
    };
    moved
        .as_bool()
        .then_some(())
        .ok_or_else(|| eyre!("the file could not be moved to the Trash"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_words_stop_before_the_one_being_typed() {
        assert_eq!(complete_end("see you so"), 8);
        assert_eq!(complete_end("see you "), 8);
        assert_eq!(complete_end("see you."), 8);
        assert_eq!(complete_end("আমি আজ"), "আমি ".len());
        assert_eq!(complete_end("word"), 0);
    }

    #[test]
    fn insertion_adds_a_space_only_between_words() {
        let next = Suggestion {
            words: vec!["the".into(), "report".into()],
            typed_prefix_chars: 0,
        };
        assert_eq!(insertion_text("I will send", &next), " the report");
        assert_eq!(insertion_text("I will send ", &next), "the report");
        assert_eq!(insertion_text("Done.", &next), " the report");
        let completion = Suggestion {
            words: vec!["regards".into()],
            typed_prefix_chars: 3,
        };
        assert_eq!(insertion_text("Best reg", &completion), "ards");
    }

    #[test]
    fn a_fix_retypes_only_from_the_first_change() {
        let sentence = Sentence {
            text: "I has two question for you.".into(),
            trailing: " ".into(),
        };
        assert_eq!(
            fix_keystrokes(&sentence, "I have two questions for you."),
            (24, "ve two questions for you. ".into())
        );
    }

    #[test]
    fn context_keeps_the_last_two_tokens() {
        assert_eq!(context_tokens("one two three "), vec!["two", "three"]);
        assert_eq!(context_tokens(""), vec![SENTENCE_START]);
        assert_eq!(context_tokens("Done. "), vec!["Done", SENTENCE_START]);
    }
}
