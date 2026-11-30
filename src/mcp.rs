//! `Hello mcp`: a read-only Model Context Protocol server over stdio, so AI apps on this
//! Mac (Claude Desktop, for example) can search the owner's dictations and read their
//! meeting notes and transcripts. It reads Hello's files directly, never writes them, and
//! never opens a network port.

use std::fs;
use std::io::{BufRead, Write};

use color_eyre::Result;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::history::HistoryEntry;

const PROTOCOL_VERSION: &str = "2025-06-18";
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;
/// Long transcripts are cut here so one answer stays a sensible size.
const MAX_TRANSCRIPT_CHARS: usize = 200_000;

pub fn run() -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle_line(&line) {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

fn handle_line(line: &str) -> Option<Value> {
    let request: Value = match serde_json::from_str(line) {
        Ok(request) => request,
        Err(error) => {
            return Some(error_reply(
                Value::Null,
                -32700,
                &format!("parse error: {error}"),
            ));
        }
    };
    // Notifications have no id and get no answer.
    let id = request.get("id")?.clone();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "hello", "version": crate::app_window::APP_VERSION},
            "instructions": "Hello is the owner's on-device dictation and meeting notes app. \
                Use these tools to look up what they dictated and what was said in their meetings.",
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => Ok(call_tool(&params)),
        _ => Err((-32601, format!("unknown method {method}"))),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => error_reply(id, code, &message),
    })
}

fn error_reply(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tools() -> Value {
    json!([
        {
            "name": "search_dictations",
            "description": "Search what the user dictated with Hello on this Mac, newest first. \
                Leave the query empty for the most recent dictations.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Words to look for (any case)."},
                    "limit": {"type": "integer", "description": "How many to return (default 20, max 200)."}
                }
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "list_meetings",
            "description": "List meetings recorded by Hello's Notetaker, newest first, with their ids.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "description": "How many to return (default 20, max 200)."}
                }
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "read_meeting",
            "description": "Read one meeting's notes and transcript (who spoke and what they said).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "The meeting id from list_meetings."}
                },
                "required": ["id"]
            },
            "annotations": {"readOnlyHint": true}
        }
    ])
}

fn call_tool(params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_LIMIT, |limit| (limit as usize).clamp(1, MAX_LIMIT));
    let outcome = match name {
        "search_dictations" => search_dictations(
            arguments.get("query").and_then(Value::as_str).unwrap_or(""),
            limit,
        ),
        "list_meetings" => list_meetings(limit),
        "read_meeting" => match arguments.get("id").and_then(Value::as_str) {
            Some(id) => read_meeting(id),
            None => Err("read_meeting needs an id from list_meetings".into()),
        },
        _ => Err(format!("unknown tool {name}")),
    };
    match outcome {
        Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
        Err(message) => json!({"content": [{"type": "text", "text": message}], "isError": true}),
    }
}

#[derive(Deserialize)]
struct HistoryFile {
    entries: Vec<HistoryEntry>,
}

fn load_history() -> Result<Vec<HistoryEntry>, String> {
    let path = crate::app_paths::support_dir()
        .map_err(|error| error.to_string())?
        .join("history.json");
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<HistoryFile>(&bytes)
            .map(|file| file.entries)
            .map_err(|error| format!("Hello's history could not be read: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("Hello's history could not be read: {error}")),
    }
}

fn search_dictations(query: &str, limit: usize) -> Result<String, String> {
    let entries = load_history()?;
    Ok(format_dictations(&entries, query, limit))
}

fn format_dictations(entries: &[HistoryEntry], query: &str, limit: usize) -> String {
    let needle = query.trim().to_lowercase();
    let mut matches: Vec<&HistoryEntry> = entries
        .iter()
        .filter(|entry| {
            needle.is_empty()
                || entry.final_text.to_lowercase().contains(&needle)
                || entry.raw_text.to_lowercase().contains(&needle)
                || entry
                    .application
                    .as_deref()
                    .is_some_and(|app| app.to_lowercase().contains(&needle))
        })
        .collect();
    matches.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms));
    if matches.is_empty() {
        return if needle.is_empty() {
            "No dictations yet.".into()
        } else {
            format!("No dictations mention \"{}\".", query.trim())
        };
    }
    matches
        .into_iter()
        .take(limit)
        .map(|entry| {
            format!(
                "{} · {}\n{}",
                local_time(entry.timestamp_ms),
                entry.application.as_deref().unwrap_or("Unknown app"),
                entry.final_text.trim()
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn list_meetings(limit: usize) -> Result<String, String> {
    let mut meetings = crate::meeting::list().map_err(|error| error.to_string())?;
    meetings.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
    if meetings.is_empty() {
        return Ok("No meetings recorded yet.".into());
    }
    Ok(meetings
        .iter()
        .take(limit)
        .map(|meeting| {
            let minutes = meeting.duration_ms.map_or(String::new(), |ms| {
                format!(" · {} min", (ms + 30_000) / 60_000)
            });
            format!(
                "{} · {}{minutes}\nid: {}",
                local_time(meeting.created_at_ms),
                meeting.title,
                meeting.id
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n"))
}

fn read_meeting(id: &str) -> Result<String, String> {
    // Ids are folder names; refuse anything that could reach outside the meetings folder.
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("That isn't a meeting id. Use an id from list_meetings.".into());
    }
    let directory = crate::meeting::root()
        .map_err(|error| error.to_string())?
        .join(id);
    if !directory.is_dir() {
        return Err(format!("No meeting has the id {id}."));
    }
    let title = crate::meeting::list()
        .ok()
        .and_then(|meetings| meetings.into_iter().find(|meeting| meeting.id == id))
        .map(|meeting| format!("{} · {}", meeting.title, local_time(meeting.created_at_ms)))
        .unwrap_or_else(|| id.to_string());
    let notes = crate::meeting::read_notes(id);
    let mut transcript = fs::read_to_string(directory.join("transcript.md")).unwrap_or_default();
    if transcript.chars().count() > MAX_TRANSCRIPT_CHARS {
        transcript = transcript.chars().take(MAX_TRANSCRIPT_CHARS).collect();
        transcript.push_str("\n\n[Transcript cut short here.]");
    }
    let mut text = format!("# {title}\n");
    text.push_str("\n## Notes\n\n");
    text.push_str(if notes.trim().is_empty() {
        "(No notes.)"
    } else {
        notes.trim()
    });
    text.push_str("\n\n## Transcript\n\n");
    text.push_str(if transcript.trim().is_empty() {
        "(No transcript yet.)"
    } else {
        transcript.trim()
    });
    Ok(text)
}

/// "2026-11-30 14:03" in the Mac's time zone.
fn local_time(timestamp_ms: u64) -> String {
    let seconds = (timestamp_ms / 1_000) as libc::time_t;
    // SAFETY: localtime_r only writes into the zeroed struct we own.
    let mut fields: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&seconds, &mut fields) }.is_null() {
        return String::new();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        fields.tm_year + 1900,
        fields.tm_mon + 1,
        fields.tm_mday,
        fields.tm_hour,
        fields.tm_min
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, timestamp_ms: u64, app: &str, text: &str) -> HistoryEntry {
        serde_json::from_value(json!({
            "id": id,
            "timestamp_ms": timestamp_ms,
            "kind": "dictation",
            "raw_text": text,
            "final_text": text,
            "application": app,
        }))
        .unwrap()
    }

    #[test]
    fn answers_the_handshake_and_lists_read_only_tools() {
        let reply = handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        )
        .unwrap();
        assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(reply["result"]["serverInfo"]["name"], "hello");
        assert!(handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
        let tools = handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let names: Vec<_> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            ["search_dictations", "list_meetings", "read_meeting"]
        );
        let unknown = handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn finds_dictations_newest_first() {
        let entries = [
            entry(1, 1_000, "Slack", "Ship the build on Monday"),
            entry(2, 2_000, "Claude", "Check the build logs"),
            entry(3, 3_000, "Mail", "Lunch at noon"),
        ];
        let found = format_dictations(&entries, "build", 10);
        assert!(
            found.find("Check the build logs").unwrap() < found.find("Ship the build").unwrap()
        );
        assert!(!found.contains("Lunch"));
        assert_eq!(format_dictations(&entries, "", 1).matches('·').count(), 1);
        assert!(format_dictations(&entries, "zebra", 10).starts_with("No dictations mention"));
    }

    #[test]
    fn refuses_meeting_ids_that_leave_the_folder() {
        assert!(read_meeting("../history").is_err());
        assert!(read_meeting("").is_err());
        let reply = call_tool(&json!({"name": "read_meeting", "arguments": {}}));
        assert_eq!(reply["isError"], true);
    }
}
