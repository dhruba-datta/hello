//! Meeting notes written by the local AI model (the one AI polish uses): a title, the main
//! points and the to-dos, plus answers to questions about one meeting. Long meetings are
//! read in pieces that fit the model, then the notes of the pieces are merged.

use std::fs;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What the model wrote about one meeting, kept in `summary.json` beside the transcript.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct MeetingSummary {
    pub title: String,
    pub points: Vec<String>,
    pub todos: Vec<String>,
    pub created_at_ms: u64,
}

/// Transcript tokens sent in one request; the model's window is 4,096 tokens and the
/// prompt and the answer need the rest.
const PIECE_TOKENS: usize = 2_200;
/// Smaller pieces for questions, so only the parts that matter are sent.
const QUESTION_PIECE_TOKENS: usize = 500;
const STEP_TIMEOUT: Duration = Duration::from_secs(150);
/// Up to this many points from the parts are kept as they are instead of merged.
const MAX_KEPT_POINTS: usize = 12;

const NOTES_PROMPT: &str = "You write notes about a meeting from its transcript. Each line of the transcript starts with who spoke.

Reply in exactly this form and nothing else:
TITLE: <a short title for the meeting, at most 8 words>
SUMMARY:
- <one main point, decision or piece of news>
- <another point>
TO-DO:
- <who will do what, and by when if it was said>

Rules:
- Use only what the transcript says. Never invent names, dates, numbers or tasks.
- 3 to 8 summary points, each one short sentence. Include every decision, amount, number and date that was said.
- Under TO-DO, list only concrete tasks someone will do (send, write, test, fix, call, deploy…), with who does it. Agreeing, listening or carrying on with the meeting are not tasks. If there are none, write \"- None\".
- The transcript was written by speech recognition and has mistakes; read past them.
- Write in English. Keep names and Bangla terms as they are.";

const MERGE_PROMPT: &str = "You are given summary points written about consecutive parts of one meeting. Merge them into one summary of the whole meeting.

Reply in exactly this form and nothing else:
TITLE: <a short title for the whole meeting, at most 8 words>
SUMMARY:
- <one main point>

Rules:
- Keep every decision, amount, number and date; drop repeats and small talk.
- 4 to 10 points, each one short sentence.
- Never add anything that is not in the points.";

const QUESTION_PROMPT: &str = "You answer a question about a meeting, using only the parts of its transcript you are given. Each line starts with who spoke.

Rules:
- Answer in one to four short sentences.
- Use only the transcript. If it doesn't answer the question, reply exactly: The meeting didn't cover that.
- The transcript was written by speech recognition and has mistakes; read past them.
- Answer in the language of the question.";

pub fn load(id: &str) -> Option<MeetingSummary> {
    let path = crate::meeting::root().ok()?.join(id).join("summary.json");
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub fn save(id: &str, summary: &MeetingSummary) -> color_eyre::Result<()> {
    let directory = crate::meeting::root()?.join(id);
    let temporary = directory.join("summary.json.tmp");
    fs::write(&temporary, serde_json::to_vec_pretty(summary)?)?;
    fs::rename(temporary, directory.join("summary.json"))?;
    Ok(())
}

/// Splits a transcript into pieces of at most `budget` tokens, keeping lines whole when
/// they fit.
pub fn pieces(transcript: &str, budget: usize) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    let mut current_tokens = 0;
    let mut push_line = |line: &str, pieces: &mut Vec<String>| {
        let tokens = crate::polish::estimated_tokens(line);
        if current_tokens + tokens > budget && !current.is_empty() {
            pieces.push(std::mem::take(&mut current));
            current_tokens = 0;
        }
        current.push_str(line);
        current.push('\n');
        current_tokens += tokens;
    };
    for line in transcript.lines().filter(|line| !line.trim().is_empty()) {
        if crate::polish::estimated_tokens(line) <= budget {
            push_line(line, &mut pieces);
            continue;
        }
        // One very long turn: cut it at words.
        let mut part = String::new();
        for word in line.split_whitespace() {
            if crate::polish::estimated_tokens(&part) + crate::polish::estimated_tokens(word)
                > budget
                && !part.is_empty()
            {
                push_line(&part, &mut pieces);
                part.clear();
            }
            if !part.is_empty() {
                part.push(' ');
            }
            part.push_str(word);
        }
        if !part.is_empty() {
            push_line(&part, &mut pieces);
        }
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    pieces
}

/// Reads the model's "TITLE / SUMMARY / TO-DO" reply. Lines outside the form are ignored.
pub fn parse(reply: &str) -> MeetingSummary {
    #[derive(PartialEq)]
    enum Section {
        None,
        Summary,
        Todos,
    }
    let mut summary = MeetingSummary::default();
    let mut section = Section::None;
    for line in reply.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let upper = line.to_uppercase();
        if let Some(title) = upper
            .starts_with("TITLE:")
            .then(|| line["TITLE:".len()..].trim())
        {
            summary.title = title.trim_matches(['"', '*']).trim().to_string();
            continue;
        }
        if upper.starts_with("SUMMARY") {
            section = Section::Summary;
            continue;
        }
        if upper.starts_with("TO-DO") || upper.starts_with("TODO") || upper.starts_with("TO DO") {
            section = Section::Todos;
            continue;
        }
        let item = line
            .trim_start_matches(['-', '*', '•'])
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .trim_start_matches(['.', ')'])
            .trim();
        if item.is_empty()
            || item.eq_ignore_ascii_case("none")
            || item.eq_ignore_ascii_case("none.")
        {
            continue;
        }
        match section {
            Section::Summary => summary.points.push(item.to_string()),
            Section::Todos => summary.todos.push(item.to_string()),
            Section::None => {}
        }
    }
    summary
}

#[cfg(test)]
fn notes_as_text(notes: &MeetingSummary) -> String {
    let mut text = format!("TITLE: {}\nSUMMARY:\n", notes.title);
    for point in &notes.points {
        text.push_str(&format!("- {point}\n"));
    }
    text.push_str("TO-DO:\n");
    if notes.todos.is_empty() {
        text.push_str("- None\n");
    }
    for todo in &notes.todos {
        text.push_str(&format!("- {todo}\n"));
    }
    text
}

/// Writes notes for a whole meeting. `transcript` has one "Name: words" line per turn.
pub fn summarize(transcript: &str) -> Result<MeetingSummary, String> {
    let pieces = pieces(transcript, PIECE_TOKENS);
    if pieces.is_empty() {
        return Err("This meeting has no transcript to summarize yet.".into());
    }
    let count = pieces.len();
    let mut notes = Vec::with_capacity(count);
    for (index, piece) in pieces.iter().enumerate() {
        let user = if count == 1 {
            format!("<transcript>\n{piece}</transcript>")
        } else {
            format!(
                "This is part {} of {count} of the meeting.\n<transcript>\n{piece}</transcript>",
                index + 1
            )
        };
        let reply = crate::polish::complete(NOTES_PROMPT, &user, 600, STEP_TIMEOUT)?;
        notes.push(parse(&reply));
    }
    let mut summary = if count == 1 {
        notes.pop().unwrap_or_default()
    } else {
        let joined = notes
            .iter()
            .enumerate()
            .map(|(index, notes)| {
                let points: String = notes
                    .points
                    .iter()
                    .map(|point| format!("- {point}\n"))
                    .collect();
                format!("Part {}:\n{points}", index + 1)
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut seen_points = std::collections::HashSet::new();
        let all_points: Vec<String> = notes
            .iter()
            .flat_map(|notes| notes.points.iter())
            .filter(|point| seen_points.insert(point.to_lowercase()))
            .cloned()
            .collect();
        let mut merged = if all_points.len() <= MAX_KEPT_POINTS {
            // Few enough to keep them all: the model only names the meeting, so nothing
            // said in a later part is squeezed out.
            let titled = parse(&crate::polish::complete(
                MERGE_PROMPT,
                &joined,
                60,
                STEP_TIMEOUT,
            )?);
            MeetingSummary {
                title: titled.title,
                points: all_points,
                ..MeetingSummary::default()
            }
        } else {
            parse(&format!(
                "{}\nTO-DO:\n",
                crate::polish::complete(MERGE_PROMPT, &joined, 700, STEP_TIMEOUT)?
            ))
        };
        // To-dos are kept word for word from each part rather than merged by the model,
        // which drops and invents them.
        let mut seen = std::collections::HashSet::new();
        merged.todos = notes
            .iter()
            .flat_map(|notes| notes.todos.iter())
            .filter(|todo| seen.insert(todo.to_lowercase()))
            .cloned()
            .collect();
        merged
    };
    if summary.points.is_empty() {
        return Err("The AI model's notes came back empty. Try again.".into());
    }
    summary.created_at_ms = crate::history::now_ms();
    Ok(summary)
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 3)
        .map(str::to_lowercase)
        .collect()
}

/// The pieces of the transcript most likely to answer `question`, in meeting order.
fn relevant(question: &str, transcript: &str) -> String {
    if crate::polish::estimated_tokens(transcript) <= PIECE_TOKENS {
        return transcript.to_string();
    }
    let wanted = words(question);
    let pieces = pieces(transcript, QUESTION_PIECE_TOKENS);
    let mut scored: Vec<(usize, usize)> = pieces
        .iter()
        .enumerate()
        .map(|(index, piece)| {
            let piece_words = words(piece);
            let score = wanted
                .iter()
                .map(|word| piece_words.iter().filter(|other| *other == word).count())
                .sum();
            (index, score)
        })
        .collect();
    scored.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));
    let mut chosen = Vec::new();
    let mut tokens = 0;
    for (index, _) in scored {
        let cost = crate::polish::estimated_tokens(&pieces[index]);
        if tokens + cost > PIECE_TOKENS {
            continue;
        }
        tokens += cost;
        chosen.push(index);
    }
    chosen.sort_unstable();
    chosen
        .into_iter()
        .map(|index| pieces[index].as_str())
        .collect::<Vec<_>>()
        .join("…\n")
}

/// Answers a question about one meeting from its transcript.
pub fn ask(question: &str, transcript: &str) -> Result<String, String> {
    if transcript.trim().is_empty() {
        return Err("This meeting has no transcript yet.".into());
    }
    let user = format!(
        "<transcript>\n{}</transcript>\n\nQuestion: {}",
        relevant(question, transcript),
        question.trim()
    );
    crate::polish::complete(QUESTION_PROMPT, &user, 320, STEP_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_notes_form() {
        let summary = parse(
            "TITLE: \"Launch plan review\"\nSUMMARY:\n- The launch moves to Monday.\n* Design is done.\nTO-DO:\n1. Rina sends the build by Friday.\n- None",
        );
        assert_eq!(summary.title, "Launch plan review");
        assert_eq!(
            summary.points,
            ["The launch moves to Monday.", "Design is done."]
        );
        assert_eq!(summary.todos, ["Rina sends the build by Friday."]);
        let empty = parse("TITLE: Chat\nSUMMARY:\n- Small talk.\nTO-DO:\n- None");
        assert!(empty.todos.is_empty());
    }

    #[test]
    fn long_transcripts_are_cut_into_pieces_that_fit() {
        let line = "Rina: ".to_string() + &"word ".repeat(200);
        let transcript = std::iter::repeat_n(line.as_str(), 40)
            .collect::<Vec<_>>()
            .join("\n");
        let parts = pieces(&transcript, 600);
        assert!(parts.len() > 1);
        for part in &parts {
            assert!(crate::polish::estimated_tokens(part) <= 600 + 260);
        }
        let total: usize = parts
            .iter()
            .map(|part| part.split_whitespace().count())
            .sum();
        assert_eq!(
            total,
            transcript.split_whitespace().count(),
            "nothing is lost"
        );
        let one_long_turn = "Rina: ".to_string() + &"word ".repeat(3_000);
        assert!(pieces(&one_long_turn, 600).len() >= 4);
    }

    #[test]
    fn questions_send_the_parts_that_mention_their_words() {
        let mut transcript = String::new();
        for index in 0..200 {
            transcript.push_str(&format!(
                "Rina: we talked about item number {index} today\n"
            ));
        }
        transcript.push_str("Arif: the budget for the launch is ten thousand taka\n");
        let chosen = relevant("What was the budget for the launch?", &transcript);
        assert!(chosen.contains("ten thousand taka"));
        assert!(crate::polish::estimated_tokens(&chosen) <= PIECE_TOKENS + 10);
    }

    /// Runs the real model on a transcript file: HELLO_POLISH_SERVER (llama.cpp server
    /// binary) and HELLO_MEETING_TRANSCRIPT ("Name: words" lines).
    #[test]
    #[ignore]
    fn summarizes_and_answers_with_the_real_model() {
        use crate::polish::*;
        let canceled = std::sync::atomic::AtomicBool::new(false);
        let progress = std::sync::atomic::AtomicU64::new(0);
        download_model(&canceled, &progress).expect("model present and verified");
        apply_settings(PolishSettings {
            enabled: true,
            length: PolishLength::Any,
            style: PolishStyle::Automatic,
            keep_ready: PolishKeepReady::TenMinutes,
            kinds: KindStyles::default(),
        });
        let path = std::env::var("HELLO_MEETING_TRANSCRIPT").expect("HELLO_MEETING_TRANSCRIPT");
        let transcript = fs::read_to_string(path).expect("transcript");
        let started = std::time::Instant::now();
        let summary = summarize(&transcript).expect("summary");
        println!(
            "{} pieces, {} ms\n{}",
            pieces(&transcript, PIECE_TOKENS).len(),
            started.elapsed().as_millis(),
            notes_as_text(&summary)
        );
        for question in [
            "What was decided?",
            "Who has to do what next?",
            "What did they say about the weather on Mars?",
        ] {
            let started = std::time::Instant::now();
            println!(
                "Q: {question}\nA: {} ({} ms)",
                ask(question, &transcript).expect("answer"),
                started.elapsed().as_millis()
            );
        }
    }
}
