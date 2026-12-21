//! Banglish: Bangla written with English letters, the way people type it in chat
//! ("ami valo achi, tumi kemon acho?"). Dictation in Bangla can be pasted this way.
//!
//! Letters are converted by rules: each consonant and vowel sign has a chat spelling, and
//! the hidden "o" sound of a bare consonant is written where it is said (the first letter
//! of a word, before another bare letter, a joined letter at a word's end) and dropped
//! where it is silent (the end of a word, before a letter with a vowel sign). English words
//! written in Bangla letters ("স্ক্রিন") then get their English spelling from a list. The
//! local AI was tried for that and left out: it fixed one word in seven, undid one the list
//! had right, and added 0.3 to 2 seconds.

/// Bangla letters, vowel signs and digits.
fn is_bangla(character: char) -> bool {
    ('\u{0980}'..='\u{09FF}').contains(&character)
}

/// Whether `text` has any Bangla letters.
pub fn has_bangla(text: &str) -> bool {
    text.chars().any(is_bangla)
}

const VIRAMA: char = '\u{09CD}';
const NUKTA: char = '\u{09BC}';

fn consonant(character: char) -> Option<&'static str> {
    Some(match character {
        'ক' => "k",
        'খ' => "kh",
        'গ' => "g",
        'ঘ' => "gh",
        'ঙ' => "ng",
        'চ' => "ch",
        'ছ' => "ch",
        'জ' => "j",
        'ঝ' => "jh",
        'ঞ' => "n",
        'ট' => "t",
        'ঠ' => "th",
        'ড' => "d",
        'ঢ' => "dh",
        'ণ' => "n",
        'ত' => "t",
        'থ' => "th",
        'দ' => "d",
        'ধ' => "dh",
        'ন' => "n",
        'প' => "p",
        'ফ' => "f",
        'ব' => "b",
        'ভ' => "v",
        'ম' => "m",
        'য' => "j",
        'র' => "r",
        'ল' => "l",
        'শ' => "sh",
        'ষ' => "sh",
        'স' => "s",
        'হ' => "h",
        '\u{09DC}' => "r",  // ড়
        '\u{09DD}' => "rh", // ঢ়
        '\u{09DF}' => "y",  // য়
        'ৎ' => "t",
        _ => return None,
    })
}

fn vowel_sign(character: char) -> Option<&'static str> {
    Some(match character {
        'া' => "a",
        'ি' | 'ী' => "i",
        'ু' | 'ূ' => "u",
        'ৃ' => "ri",
        'ে' => "e",
        'ৈ' => "oi",
        'ো' => "o",
        'ৌ' => "ou",
        _ => return None,
    })
}

fn vowel(character: char) -> Option<&'static str> {
    Some(match character {
        'অ' => "o",
        'আ' => "a",
        'ই' | 'ঈ' => "i",
        'উ' | 'ঊ' => "u",
        'ঋ' => "ri",
        'এ' => "e",
        'ঐ' => "oi",
        'ও' => "o",
        'ঔ' => "ou",
        _ => return None,
    })
}

/// One sound unit of a word: its consonants and what follows them.
struct Unit {
    letters: String,
    /// How many consonants are joined in it (a joined end keeps its "o": কষ্ট, koshto).
    consonants: usize,
    vowel: Vowel,
}

enum Vowel {
    /// A bare consonant: the hidden "o", said or silent.
    Hidden,
    /// A vowel sign or a vowel letter.
    Written(&'static str),
    /// No vowel: a consonant with a virama, or a sign like ং.
    None,
}

/// Puts য়, ড় and ঢ় into one code each, whichever way they were stored.
fn joined_nukta(word: &str) -> Vec<char> {
    let mut characters: Vec<char> = Vec::with_capacity(word.len());
    for character in word.chars() {
        if character == NUKTA
            && let Some(last) = characters.last_mut()
        {
            *last = match *last {
                'য' => '\u{09DF}',
                'ড' => '\u{09DC}',
                'ঢ' => '\u{09DD}',
                other => other,
            };
            continue;
        }
        characters.push(character);
    }
    characters
}

fn units(word: &str) -> Vec<Unit> {
    let characters = joined_nukta(word);
    let mut units: Vec<Unit> = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if let Some(first) = consonant(character) {
            let mut letters = first.to_string();
            let mut consonants = 1;
            index += 1;
            // Joined consonants: virama then another consonant.
            while index + 1 < characters.len()
                && characters[index] == VIRAMA
                && let Some(next) = consonant(characters[index + 1])
            {
                if characters[index + 1] == 'য' {
                    // য-ফলা doubles the consonant inside a word (জন্য, jonno) and is
                    // silent at its start (ব্যাংক, bank).
                    if !units.is_empty() {
                        let last = letters.chars().last().map(String::from).unwrap_or_default();
                        letters.push_str(&last);
                    }
                    consonants += 1;
                } else {
                    letters.push_str(next);
                    consonants += 1;
                }
                index += 2;
            }
            let vowel = match characters.get(index) {
                Some(&VIRAMA) => {
                    index += 1;
                    Vowel::None
                }
                Some(&sign) if vowel_sign(sign).is_some() => {
                    index += 1;
                    Vowel::Written(vowel_sign(sign).unwrap_or_default())
                }
                _ => Vowel::Hidden,
            };
            units.push(Unit {
                letters,
                consonants,
                vowel,
            });
            continue;
        }
        // "অ্যা" (actually, app): the joining mark and য after a vowel letter make an "a"
        // sound, written by the া that follows.
        if character == VIRAMA {
            if characters.get(index + 1) == Some(&'য') {
                index += 1;
                if let Some(Unit {
                    consonants: 0,
                    vowel: Vowel::Written(sound),
                    ..
                }) = units.last_mut()
                    && *sound == "o"
                {
                    *sound = "";
                }
            }
            index += 1;
            continue;
        }
        let (letters, vowel) =
            if let Some(sound) = vowel(character).or_else(|| vowel_sign(character)) {
                (String::new(), Vowel::Written(sound))
            } else {
                let letters = match character {
                    'ং' | 'ঙ' => "ng".to_string(),
                    'ঃ' | 'ঁ' => String::new(),
                    '০'..='৯' => char::from_digit(character as u32 - '০' as u32, 10)
                        .map_or_else(String::new, String::from),
                    '।' | '॥' => ".".to_string(),
                    other => other.to_string(),
                };
                (letters, Vowel::None)
            };
        units.push(Unit {
            letters,
            consonants: 0,
            vowel,
        });
        index += 1;
    }
    units
}

/// One Bangla word in Banglish.
fn word(bangla: &str) -> String {
    let units = units(bangla);
    let mut out = String::new();
    for (index, unit) in units.iter().enumerate() {
        out.push_str(&unit.letters);
        match unit.vowel {
            Vowel::Written(sound) => out.push_str(sound),
            Vowel::None => {}
            Vowel::Hidden => {
                let last = index + 1 == units.len();
                let said = if last {
                    // A word's end is silent, unless it is a joined letter or the only one.
                    unit.consonants > 1 || units.len() == 1
                } else if index == 0 {
                    true
                } else {
                    // Silent before a letter that carries its own vowel sign.
                    !matches!(units[index + 1].vowel, Vowel::Written(_))
                        || units[index + 1].consonants == 0
                };
                if said {
                    out.push('o');
                }
            }
        }
    }
    out
}

/// English words often written in Bangla letters, by their Banglish spelling.
const ENGLISH: &[(&str, &str)] = &[
    ("aikon", "icon"),
    ("aiti", "IT"),
    ("aidiya", "idea"),
    ("apdet", "update"),
    ("aplikeshon", "application"),
    ("betar", "better"),
    ("bijnes", "business"),
    ("chek", "check"),
    ("dijain", "design"),
    ("dokument", "document"),
    ("deta", "data"),
    ("dedlain", "deadline"),
    ("akchuyali", "actually"),
    ("feshbuk", "Facebook"),
    ("fesbuk", "Facebook"),
    ("fail", "file"),
    ("fon", "phone"),
    ("indastri", "industry"),
    ("indivijuyal", "individual"),
    ("hostel", "hostel"),
    ("klas", "class"),
    ("kolej", "college"),
    ("iunivarsiti", "university"),
    ("ejam", "exam"),
    ("riviu", "review"),
    ("sabmit", "submit"),
    ("apload", "upload"),
    ("daunlod", "download"),
    ("onlain", "online"),
    ("grup", "group"),
    ("vidio", "video"),
    ("sistem", "system"),
    ("seting", "setting"),
    ("plyatform", "platform"),
    ("pasoyard", "password"),
    ("intaraviu", "interview"),
    ("imeil", "email"),
    ("issu", "issue"),
    ("klayent", "client"),
    ("kampani", "company"),
    ("kompani", "company"),
    ("kompiutar", "computer"),
    ("kol", "call"),
    ("laik", "like"),
    ("link", "link"),
    ("lyaptop", "laptop"),
    ("laptop", "laptop"),
    ("logo", "logo"),
    ("mesej", "message"),
    ("miting", "meeting"),
    ("moniter", "monitor"),
    ("nambar", "number"),
    ("ofis", "office"),
    ("oke", "OK"),
    ("okke", "OK"),
    ("pej", "page"),
    ("plis", "please"),
    ("plyan", "plan"),
    ("prajekt", "project"),
    ("projekt", "project"),
    ("problem", "problem"),
    ("propojal", "proposal"),
    ("rait", "right"),
    ("ripot", "report"),
    ("riport", "report"),
    ("sheyar", "share"),
    ("shiyar", "share"),
    ("skrin", "screen"),
    ("skrinshot", "screenshot"),
    ("sarvis", "service"),
    ("tim", "team"),
    ("taim", "time"),
    ("task", "task"),
    ("tiket", "ticket"),
    ("websait", "website"),
    ("oyebsait", "website"),
    ("joom", "Zoom"),
];

/// Bangla endings that follow an English word: স্ক্রিনটা, screen ta.
const ENDINGS: &[&str] = &[
    "gulo", "gula", "guli", "der", "dor", "kei", "tei", "ta", "ti", "er", "ke", "te", "re", "r",
    "e",
];

fn english(banglish: &str) -> Option<(&'static str, &'static str)> {
    let lookup = |stem: &str| {
        ENGLISH
            .iter()
            .find(|(spelled, _)| *spelled == stem)
            .map(|(_, english)| *english)
    };
    if let Some(english) = lookup(banglish) {
        return Some((english, ""));
    }
    // A joined ending gets a spoken "o" (টাস্ক, tasko), which English words don't have.
    if let Some(english) = banglish.strip_suffix('o').and_then(lookup) {
        return Some((english, ""));
    }
    ENDINGS.iter().find_map(|ending| {
        let stem = banglish.strip_suffix(ending)?;
        (stem.len() >= 3).then_some(())?;
        lookup(stem).map(|english| (english, *ending))
    })
}

/// Bangla text in Banglish by rules alone; other text stays as it is.
pub fn convert(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        let spelled = word(run);
        match english(&spelled) {
            Some((english, "")) => out.push_str(english),
            Some((english, ending)) => {
                out.push_str(english);
                out.push(' ');
                out.push_str(ending);
            }
            None => out.push_str(&spelled),
        }
        run.clear();
    };
    for character in text.chars() {
        if is_bangla(character) && !matches!(character, '।' | '॥') {
            run.push(character);
        } else {
            flush(&mut run, &mut out);
            out.push(match character {
                '।' | '॥' => '.',
                other => other,
            });
        }
    }
    flush(&mut run, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyday_bangla_reads_as_chat_banglish() {
        for (bangla, banglish) in [
            (
                "আমি ভালো আছি, তুমি কেমন আছো?",
                "ami valo achi, tumi kemon acho?",
            ),
            ("কাজ করতেছিলাম", "kaj kortechilam"),
            ("আপনাকে", "apnake"),
            ("একটু", "ektu"),
            ("বলছে", "bolche"),
            ("থাকলেই", "thaklei"),
            ("একসাথে", "eksathe"),
            ("আজকে", "ajke"),
            ("এখন", "ekhon"),
            ("বাংলা", "bangla"),
            ("জন্য", "jonno"),
            ("কষ্ট", "koshto"),
            ("ভাই", "vai"),
            ("করো", "koro"),
            ("না", "na"),
            ("যাওয়া", "jaoya"),
            ("বাড়ি", "bari"),
            ("৩টা", "3ta"),
            ("ঠিক আছে।", "thik ache."),
        ] {
            assert_eq!(convert(bangla), banglish, "{bangla}");
        }
    }

    #[test]
    fn nukta_letters_read_the_same_either_way() {
        // য় as one code, and as য followed by the nukta.
        assert_eq!(convert("শে\u{09DF}ার"), "share");
        assert_eq!(convert("শে\u{09AF}\u{09BC}ার"), "share");
    }

    #[test]
    fn english_words_get_english_spelling_and_keep_their_endings() {
        assert_eq!(
            convert("তুমি একটু স্ক্রিনটা শেয়ার করো"),
            "tumi ektu screen ta share koro"
        );
        assert_eq!(convert("আমি প্রপোজালটা পাঠাইছি"), "ami proposal ta pathaichi");
        assert_eq!(convert("টিমের মিটিং"), "team er meeting");
        assert_eq!(
            convert("ক্লায়েন্টদের সাথে, তুমি কি হোস্টেলে থাকো, রাইট?"),
            "client der sathe, tumi ki hostel e thako, right?"
        );
        assert_eq!(convert("লোগোগুলা বেটার"), "logo gula better");
        assert_eq!(convert("অ্যাকচুয়ালি ইস্যুটা"), "actually issue ta");
        assert_eq!(convert("পরের টাস্ক নিয়ে"), "porer task niye");
        // English already in English letters stays as it is.
        assert_eq!(
            convert("আমি আজকে office এ যাবো না, please"),
            "ami ajke office e jabo na, please"
        );
    }

    #[test]
    fn saved_settings_keep_bangla_letters() {
        let saved: crate::app_settings::MultilingualSettings = serde_json::from_str(
            r#"{"enabled":true,"routing":"main","second":{"model":"whisper_large_v3_turbo_bn","language":"bn","recognition_hints":""},"collect_samples":true}"#,
        )
        .unwrap();
        assert!(!saved.banglish);
    }

    /// Prints each line of `HELLO_BANGLISH_FILE` in Banglish.
    #[test]
    #[ignore = "needs HELLO_BANGLISH_FILE"]
    fn prints_a_file_in_banglish() {
        let path = std::env::var("HELLO_BANGLISH_FILE").unwrap();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            println!("{line}\n  {}", convert(line));
        }
    }
}
