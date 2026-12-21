# Hello architecture

Hello is a native macOS dictation and meeting-notes app in Rust (GPUI for the UI, Metal for the
recording indicator). Read this before changing behaviour.

## Principles

- **On-device only.** No cloud services, paid APIs, accounts or telemetry. Speech, AI polish
  and meeting summaries run on the Mac. The network is used only to download models the user
  picks and to check for updates.
- **Keep behaviour working.** Add features in focused modules and keep existing tests passing.
- **Settings and data** live in `~/Library/Application Support/voice-control` (settings,
  history, dictionary, models, meetings, logs). Never delete it. New settings fields need
  `#[serde(default)]` so older settings files keep loading.
- **Stable signing.** Package with `package-hello.sh` and sign with one stable certificate, so
  macOS privacy permissions survive updates.
- **Plain UI text.** Short, clear sentences.

## Modules

| Area | Modules |
|------|---------|
| App shell | `main` (CLI, previews, startup), `app_window` (window, pages, Settings sheet), `desktop_ui` (colours, controls, icons), `status_item`, `login_item`, `onboarding`, `permission_guide` + `native/permission_guide.m`, `notice` + `notice_pill` (short messages under the menu bar), `popup_window` (shared by small floating windows), `relaunch`, `sparkle`, `ui_watchdog`, `window_key_fix`, `window_zoom`, `settings_search`, `instance` |
| Settings | `app_settings` (persisted settings and runtime switches), `app_paths`, `config` |
| Audio and shortcuts | `audio`, `dictation_audio`, `suppression` (event tap and shortcut state machine), `keyboard`, `shortcut_clashes`, `universal_control` (which Mac the pointer is on), `recording_environment`, `microphone_activity` |
| Dictation pipeline | `recognition` (listener), `dictation` (capture and resampling), `parakeet` (model runtime, language routing, Bangla + English mixing, text pipeline), `banglish` (Bangla dictation in English letters), `transcription*` (catalog, downloads, service), `gguf_session`, `apple_speech`, `moonshine` |
| Text | `smart_editing`, `polish` (on-device AI polish), `polish_ahead` (polishing while the owner still speaks), `transforms`, `dictionary`, `corrections` (learning from fixes), `dictation_processor` (Modes), `text_replacements`, `spoken_text`, `paste`, `context`, `accessibility` |
| Indicator | `dictation_indicator` + `dictation_indicator.metal` (Rust and Metal uniform layouts must match), `hands_free_buttons` |
| Typing suggestions | `typing`, `typing_model`, `typing_ai`, `typing_overlay` |
| Notetaker | `meeting`, `meeting_watcher`, `meeting_detection`, `meeting_offer` (the card that offers to take notes), `meeting_live`, `meeting_echo` (call audio heard by the microphone), `meeting_context`, `meeting_summary`, `calendar`, `speakers` |
| Voice Commands | `commands`, `command_grammar`, `personal_commands` + `sdk/commands` (TypeScript kit, run with Bun) |
| History and stats | `history`, `events`, `language_samples`, `application_catalog`, `desktop_activity` |
| Other apps | `mcp` (read-only MCP server, `Hello mcp`), `local_api` |
| Developer tools | `developer_control`, `dashboard`, `dictation_diagnostics`, `transcription_benchmark`, `moonshine_lab` |

## Behaviour to preserve

- Dictation starts on the configured shortcut (Option by default), supports a double-press
  hands-free lock and pastes into the focused app. Another Hello shortcut pressed while
  recording discards that recording.
- The text pipeline is smart editing, then AI polish, then the dictionary, then Modes, for
  pasted and sent dictation only. AI polish falls back to the spoken text when it is slow or
  its result looks wrong.
- Bangla + English: Auto-detect cuts recordings into 1.5–3 s pieces at quiet moments, detects
  each piece's language with Whisper base, and routes spans to the English or Bangla model.
  Non-English detections count as Bangla when Bangla is the second language. Meetings check
  every chunk's language whatever the dictation routing.
- Voice commands, Transforms, typing suggestions and Help tune Bangla are opt-in and default off.
- Meeting recordings, speaker voices and calendar data stay on the Mac. Deleting a meeting
  moves it to the Trash.

## Build and test

```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer MACOSX_DEPLOYMENT_TARGET=15.0
node sdk/commands/build.mjs
cargo build --release
cargo fmt
cargo test --release
```

Tests that need real models or audio are marked `#[ignore]` with the environment variables
they read. Run them with `cargo test --release <name> -- --ignored --nocapture`.
`voice-control preview <page>` opens one page with sample data.
