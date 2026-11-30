//! Finds settings by name or by everyday words for them ("mic", "hotkey", "dark mode"),
//! for the search field at the top of the sidebar.

/// One setting someone might look for.
pub struct SearchEntry<P> {
    /// The setting's name as it appears on its page.
    pub title: &'static str,
    /// The page that holds it.
    pub page: P,
    /// Other words people use for it, separated by spaces.
    pub keywords: &'static str,
}

/// The most results the sidebar shows.
pub const MAX_RESULTS: usize = 8;

/// The entries matching `query`, best first. Every word of the query must match the
/// start of a word in the title or keywords, so "mic" finds "Microphone" and "dark the"
/// finds "Theme" through its keyword "dark". Titles beat keywords, and a title that
/// starts with the query beats one that only contains it.
pub fn search<'a, P>(entries: &'a [SearchEntry<P>], query: &str) -> Vec<&'a SearchEntry<P>> {
    let terms = words(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u32, usize, &SearchEntry<P>)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| score(entry, query, &terms).map(|score| (score, index, entry)))
        .collect();
    // Higher score first; ties keep the sidebar's order.
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(MAX_RESULTS)
        .map(|(_, _, entry)| entry)
        .collect()
}

fn score<P>(entry: &SearchEntry<P>, query: &str, terms: &[String]) -> Option<u32> {
    let title = words(entry.title);
    let keywords = words(entry.keywords);
    let mut score = 0;
    for term in terms {
        if title.iter().any(|word| word.starts_with(term.as_str())) {
            score += 3;
        } else if keywords.iter().any(|word| word.starts_with(term.as_str())) {
            score += 1;
        } else {
            return None;
        }
    }
    if entry
        .title
        .to_lowercase()
        .starts_with(query.trim().to_lowercase().as_str())
    {
        score += 4;
    }
    Some(score)
}

fn words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries() -> Vec<SearchEntry<u8>> {
        vec![
            SearchEntry {
                title: "Microphone",
                page: 1,
                keywords: "mic input device headset",
            },
            SearchEntry {
                title: "Theme",
                page: 2,
                keywords: "dark light auto mode colours",
            },
            SearchEntry {
                title: "Dictation shortcut",
                page: 1,
                keywords: "hotkey key option hold",
            },
            SearchEntry {
                title: "Paste last dictation",
                page: 1,
                keywords: "repaste again shortcut",
            },
        ]
    }

    fn titles(query: &str) -> Vec<&'static str> {
        let entries = entries();
        search(&entries, query)
            .into_iter()
            .map(|entry| entry.title)
            .collect()
    }

    #[test]
    fn finds_settings_by_name_and_by_everyday_words() {
        assert_eq!(titles("mic"), ["Microphone"]);
        assert_eq!(titles("dark mode"), ["Theme"]);
        assert_eq!(titles("Hotkey"), ["Dictation shortcut"]);
    }

    #[test]
    fn titles_rank_above_keywords() {
        // "Dictation shortcut" has "shortcut" in its title; "Paste last" only as a keyword.
        assert_eq!(
            titles("shortcut"),
            ["Dictation shortcut", "Paste last dictation"]
        );
        // A title that starts with the query comes first.
        assert_eq!(titles("dictation")[0], "Dictation shortcut");
    }

    #[test]
    fn every_word_must_match_and_empty_finds_nothing() {
        assert!(titles("mic dark").is_empty());
        assert!(titles("   ").is_empty());
        assert!(titles("zzz").is_empty());
    }
}
