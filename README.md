<p align="center">
  <img src="branding/AppIcon-1024.png" width="112" height="112" alt="Hello app icon" />
</p>

<h1 align="center">Hello</h1>

<p align="center">
  <strong>Free, private, open-source voice dictation and meeting notes for the Mac.</strong><br />
  Everything runs on your Mac. No accounts, no cloud, no API keys.<br />
  A <a href="https://minutecampus.com">Minute Campus</a> product · <a href="https://hello.minutecampus.com">hello.minutecampus.com</a>
</p>

<p align="center">
  <a href="https://hello.minutecampus.com/download"><strong>Download for Mac</strong></a> ·
  <a href="https://hello.minutecampus.com">Website</a> ·
  <a href="https://github.com/dhruba-datta/hello/releases">All releases</a>
</p>

---

Hello turns your voice into text in any app. Hold a shortcut, speak, let go, and the text
appears where your cursor is. It also takes notes during meetings, tells speakers apart, and
understands **Bangla and English, even when you switch languages mid-sentence**.

Hello is a native macOS app written in Rust. Speech recognition runs on your Mac's GPU with
Metal, so dictation is fast and works offline.

> **Status:** stable releases for Apple silicon Macs on macOS 15 or newer. Everything lives in
> this one repository: the app's source, every release (`Hello.dmg` under
> [Releases](https://github.com/dhruba-datta/hello/releases)), the update feed and the
> [website](website/). Hello is free and released under the MIT License.

## Screenshots

<p align="center">
  <img src="docs/screenshots/home.png" width="49%" alt="Home: meeting notes and recent dictations" />
  <img src="docs/screenshots/meetings.png" width="49%" alt="Notetaker: a meeting transcript with speakers" />
</p>
<p align="center">
  <img src="docs/screenshots/history.png" width="49%" alt="History: what was pasted and what was said" />
  <img src="docs/screenshots/insights.png" width="49%" alt="Insights: time saved, activity calendar and when you dictate" />
</p>
<p align="center">
  <img src="docs/screenshots/transforms.png" width="49%" alt="Transforms: rewrite selected text with one key" />
</p>

The screenshots use sample data.

## Contents

- [Screenshots](#screenshots)
- [Features](#features)
- [Privacy](#privacy)
- [Requirements](#requirements)
- [Getting started](#getting-started)
- [Using Hello](#using-hello)
- [Speech models](#speech-models)
- [How it works](#how-it-works)
- [Building from source](#building-from-source)
- [Releasing](#releasing)
- [Website](#website)
- [Project layout](#project-layout)
- [Troubleshooting](#troubleshooting)
- [Contributing](#contributing)
- [License](#license)

## Features

### Dictation
- **Hold to talk:** hold the shortcut (Option by default), speak, and release. The text is
  pasted into the app you're using.
- **Hands-free lock:** double-tap the shortcut to keep recording without holding it.
- **Paste last:** paste the previous dictation again with its own shortcut.
- **On-device models:** choose from several speech models. Each one is downloaded once and
  runs locally.
- **History:** dictations are kept on your Mac (with a retention setting), searchable and
  copyable. "Add to Dictionary" turns a dictation into a dictionary entry.
- **Paste check:** after pasting, Hello looks at the text field. If the app ignored the paste,
  your dictation stays on the clipboard and Hello tells you to press ⌘V.
- **Password fields:** when another app holds secure keyboard input (a password field, or a
  terminal's secure entry) for a while, Hello explains why its shortcut isn't working.
- **Stuck keys:** after each dictation Hello releases modifier keys that macOS still thinks are
  held, so a swallowed key-up never leaves Option or Command stuck.

### Typing suggestions
Hello is for typing too. Turn on **Writing → Typing suggestions → Suggest while typing** and Hello learns the words
and phrases you type, in any app, and suggests the next ones as grey text right after the cursor,
inside the text box. Press **Tab** to accept, or keep typing. It starts silent: a fresh install suggests nothing
until it has seen how you write, and it only offers words it has seen you use often.
- Learns from your typing (switchable) and from your dictations; English, Bangla or mixed.
- **Check grammar** (needs AI polish): when you stop typing, Hello checks the sentence before
  the cursor with the AI model on your Mac and shows the fix. **Tab** uses it. A sentence that
  is right, or only lacks a capital or a full stop, is left alone.
- **Finish my sentence** (needs AI polish): stop typing for a moment and the AI writes the rest
  of your sentence in grey, word by word and in the style of your own everyday sentences, or the next one after a full stop (English). **Tab** uses it;
  typing the same words shortens it. **⌥Tab** asks for it at once.
- Everything stays in `typing-model.json` on your Mac. Password fields are never read, Hello
  pauses while another app holds secure input, and **Forget everything** moves the learned
  model to the Trash.
- Apps that hide their text from Accessibility (some terminals and editors) get no
  suggestions.

### Dictionary and snippets
Names and terms Hello should get right, and short phrases that paste a saved text. Kept in
`dictionary.json` on your Mac.
- **Words:** add a name or term once; models that take hints hear it before every dictation
  (Whisper and the Bangla model), and every model gets a fix-up pass afterwards: the word's
  spelling and capitals, close misspellings, and anything you listed under "often heard as".
- **Snippets:** mark an entry as a snippet, say its phrase ("my sign-off"), and Hello pastes the
  saved text instead. Works for a whole dictation or one sentence of it.
- **Star** the entries that matter most; they go first in the recognition hints.
- **Learns from your fixes:** when you correct a name right after dictating it ("Annika" to
  "Anika"), Hello adds it to the dictionary, marked ✦ under Learned. It reads only the field
  you dictated into. Turn it off in Settings → Advanced → Learning.
- **Names on screen (optional):** while you dictate, Hello reads the names in the front window
  so it spells them right.
- Snippets are a tab of the Dictionary page.

### Transforms
Select text in any app and press ⌥1 to ⌥9: the AI model on your Mac rewrites it in place
(Polish, Shorter, More formal, More casual, Bullet points, To English, বাংলায়, Clear prompt,
Friendly reply; each one can be edited). ⌘Z in the app brings the original back. Off until you
turn it on, because ⌥1 to ⌥9 normally type symbols. Optional: select text, dictate an
instruction like "make this shorter", and Hello rewrites the selection instead of typing.
Needs AI polish.

### Smart editing
Cleans up speech as you dictate. Each rule can be turned on or off:
- Removes filler sounds ("um", "uh", "erm").
- "**scratch that**" deletes the previous phrase.
- "**new line**" and "**new paragraph**" insert breaks.
- "**number one … number two …**" becomes a numbered list.
- **End with a full stop:** adds "." (or "।" after Bangla) when you stop mid-sentence.
- **Bangla full stop:** a "." the model wrote after Bangla becomes "।" (decimals are kept).
- **Numbers in Bangla:** keep digits as spoken, or write them as ১২৩ or 123 in Bangla sentences.
- **Spacing:** a new dictation gets a space (and a capital after a full stop) when it follows
  text that is already there.

### AI polish (optional, off by default)
A small AI model (Qwen3 4B, a 2.5 GB download) tidies each dictation before it pastes: it removes
filler words and false starts, keeps only your correction when you change your mind, and fixes
punctuation. It runs on your Mac. Choose a style (Automatic follows the app, or Natural, Casual,
Formal, AI prompt) and how long a dictation may be. With Automatic you can pick the style for
chat apps, email and everything else; AI assistants and code editors always get the direct one. If the model is slow or gets it wrong, Hello
pastes what you said. History shows both versions and can copy what you said.

### Share with AI apps
AI apps that support MCP can search your dictations and read your meeting notes. General →
AI Apps → **Copy setup** copies the entry to add to the app's MCP settings. It is read-only and
runs `Hello mcp` on your Mac; Hello opens no network connection for it.

### Bangla + English
- Speak Bangla, English, or both. Hello listens to each 1.5–3 second piece of a recording,
  detects its language, and sends it to the right model: an English model for English and a
  Bangla model for Bangla.
- **Switch mid-sentence:** English sentences with Bangla phrases (and the reverse) are put
  back together in order. Bangla words inside an English stretch are found with word timings
  and the macOS spell checker, then transcribed again in Bangla.
- Choose **Auto-detect**, **English** or **Bangla** at any time.
- **Help tune Bangla** (optional, off by default) saves your recordings on your Mac so language
  detection can be tuned to your voice.

### Notetaker (meetings)
- Notices when a call starts in a meeting app or a browser tab and offers to take notes. Once
  you start, it records and transcribes the call live, on your Mac. Nothing joins the call.
- **Where and what:** platform, app, browser profile, signed-in account, meeting code and link.
- **Calendar (optional):** matches the call to the event on your calendar, with its title,
  organizer and attendees.
- **Who spoke:** separates speakers with an on-device voice model (28 MB). Name a speaker
  once and Hello recognizes that voice in later meetings.
- **Summary:** with AI polish on, Hello writes a summary, the decisions and the to-dos when a
  meeting ends, on your Mac, and names an untitled meeting. **Ask** a question about a
  meeting in the box under it.
- Search all notes, see today's calendar events with a Take notes button, and press **⌥M** to
  start or stop notes (change it in Settings → Dictation → Shortcuts).
- Summary, Transcript, My notes and Details tabs. Copy; the ⋯ menu has **Export** as Markdown
  to Downloads, Show files, and Delete (moves the meeting to the Trash).

### Modes
Per-app and per-website behaviour: word replacements and text rules that apply only
in the apps and sites you choose (for example, different spellings in Slack and in your code
editor).

### Voice commands (optional, off by default)
Say commands such as "open Safari". Uses a small local model. You can write your own commands
in TypeScript; they run with [Bun](https://bun.sh).

### Personal touches
- **Home:** a greeting, your meetings and your newest dictations.
- **Insights:** words dictated, speaking speed compared with typing, a streak
  calendar, a 14-day chart, the apps and kinds of apps you dictate in, and how much you say in
  Bangla and English.
- **Appearance:** Light, Dark or Auto (follows macOS). The recording indicator comes in 17
  styles (Wave, Orb, Line, Dots, Pulse, Equalizer, Spectrum, Twin, Meter, Pixels, Ripple, Halo,
  Blob, Comet, Dot, Aurora and Classic), each with a live preview. Place it at the top or bottom
  of the screen, on the left, in the center or on the right. The menu bar and Dock icons can be
  shown or hidden.
- **Sounds:** start and stop sounds with several themes and a volume setting.

## Privacy

- Audio is recorded and transcribed **on your Mac**. Nothing is uploaded.
- Hello has **no accounts, telemetry, analytics or AI service integrations**. The only network
  use is downloading the speech and AI models you choose and checking
  `hello.minutecampus.com/appcast.xml` once a day for updates.
- Settings, history, models and meeting notes live in
  `~/Library/Application Support/voice-control`.
- Calendar access, speaker recognition and Help tune Bangla are opt-in.

## Requirements

- A Mac with Apple silicon (M1 or newer) on **macOS 15 Sequoia** or newer.
- About 1–2 GB of free space for speech models. Bangla adds about 900 MB.
- Permissions, granted during setup:
  - **Microphone:** to hear you.
  - **Input Monitoring:** to notice the shortcut in any app.
  - **Accessibility:** to paste text into the app you're using and read meeting window titles.
  - **Calendars** (optional): for Notetaker's calendar matching.

## Getting started

**Easiest: one command, no macOS warning.** Open Terminal, paste this and press Return:

```bash
curl -fsSL https://hello.minutecampus.com/install.sh | sh
```

It downloads the latest Hello, checks that it is signed with Hello's own certificate (anything
else is refused), replaces an older copy (putting it back if anything fails), puts Hello in
Applications and opens it. Run it again to update Hello, or when Hello is missing from the Apps
library: it takes other copies of Hello (in the Trash, Downloads or an opened Hello.dmg) off
macOS's list of apps.
Files that Terminal downloads aren't marked as coming from the internet, so macOS opens Hello
without asking. Read [the script](website/install.sh) first if you like.

**Or download Hello.dmg** from [hello.minutecampus.com](https://hello.minutecampus.com), open it
and drag Hello into Applications. The first time you open it, macOS says it could not verify
Hello: click **Done**, then open **System Settings → Privacy & Security**, scroll down to
Security and click **Open Anyway** next to Hello (it shows for about an hour). Apple removes this
step only for apps from paid developer accounts; you do it once.

Or build it from source (below). Then:

1. Open **Hello** from Applications.
2. Follow setup: grant the permissions and download a speech model.
3. Click into any text field, hold **Option**, speak, and release.
4. For Bangla: open **Dictation → Languages**, turn on **Bangla + English**, then add the
   Bangla model and the language detector.

### Updates
Hello checks for updates once a day. When one is ready it shows what's new; confirm, and it
downloads, installs and reopens. Check by hand from the menu bar icon → **Check for Updates…**,
or Settings → General. Updates are signed (Ed25519) and verified before they install.

## Using Hello

The sidebar holds your pages in three groups: **Overview** (Home, Notetaker, History, Insights),
**Your words** (Dictionary, Modes) and **Tools** (Writing, Voice commands). Your profile, Help and
Settings are at the bottom. Settings (or ⌘,) open as a sheet over the page you are on. A meeting,
dictation, mode or command opens on its own page; Back or Esc returns to the list. Less used
actions are in a ⋯ menu.

| Where | What you can do |
|-------|-----------------|
| **Home** | Your meetings and your newest dictations |
| **Notetaker** | Meeting detection, calendar, speaker recognition, and all meeting notes |
| **History** | Past dictations; the ⋯ menu sets how long they are kept and clears them |
| **Insights** | Your dictation stats, streaks, apps and languages |
| **Dictionary** | Words, Learned and Snippets tabs: words Hello should know, "often heard as" corrections, phrases that paste a saved text |
| **Modes** | Per-app replacements and text rules |
| **Writing** | Transforms (⌥1 to ⌥9 rewrites of selected text, rewrite by voice) and Typing suggestions (next words, Check grammar, Finish my sentence) |
| **Voice commands** | Commands you say (optional), and your own commands |
| Settings → **General** | Open at login, menu bar and Dock icons, AI apps, version and updates |
| Settings → **Dictation** | Speech model, microphone, languages, shortcuts (click the keys to change them; ⋯ to test or turn off), other sound while dictating, AI polish |
| Settings → **Appearance** | Light / Dark / Auto, recording indicator position and style |
| Settings → **Sounds** | Sound theme and volume |
| Settings → **Advanced** | Smart editing, learning, microphone mode |
| Settings → **Account** | Your display name |

Keyboard: ⌘0 Insights, ⌘1 General, ⌘2 Dictation, ⌘3 Dictionary, ⌘4 Modes, ⌘5 Voice commands,
⌘6 Typing suggestions, ⌘7 Notetaker, ⌘8 History, ⌘9 Appearance, ⌘, Settings. Esc closes the
Settings sheet.

## Speech models

| Model | Used for | Size |
|-------|----------|------|
| Parakeet English 0.6B (Q8) | Main English dictation, with word timings | ~730 MB |
| Whisper large-v3-turbo (Q8) | Many languages | ~886 MB |
| Whisper large-v3-turbo Bangla (Q8) | Bangla | ~886 MB |
| Whisper base (Q8) | Language detection only | ~85 MB |
| CAM++ speaker model | Telling meeting speakers apart | 28 MB |
| Moonshine | Voice Commands | small |

Models are downloaded from inside the app and stored in
`~/Library/Application Support/voice-control/models`.

The Bangla model is hosted at
[huggingface.co/dhruba-datta/hello-bangla](https://huggingface.co/dhruba-datta/hello-bangla).

## How it works

1. **Shortcut:** `recognition.rs` watches the keyboard (Input Monitoring) for the dictation
   shortcut. Holding it starts recording; a double-tap locks it on.
2. **Audio:** the microphone is captured at 16 kHz while the on-screen indicator
   (`dictation_indicator.rs`, drawn with Metal) shows your voice level.
3. **Speech to text:** `parakeet.rs` runs the chosen model on the GPU. With Bangla + English on,
   the recording is cut into short pieces, each piece's language is detected, and each is sent
   to the English or the Bangla model; the results are joined back in order.
4. **Clean up:** `smart_editing.rs` applies the rules you turned on, then Modes apply per-app
   replacements and transformations.
5. **Paste:** `paste.rs` reads a little of the text before the cursor (Accessibility) to get
   spacing right, puts the text on the clipboard, pastes it, and restores your clipboard.
6. **History:** the result is saved on your Mac (`history.rs`) and counted in Insights.

The Notetaker (`meeting*.rs`) runs the same speech pipeline on longer chunks of a call, adds
speaker separation (`speakers.rs`) and optional calendar matching (`calendar.rs`).

The window and menus are built with GPUI, a GPU-accelerated Rust UI framework. Updates use
Sparkle, loaded from `Hello.app/Contents/Frameworks`.

## Building from source

### Prerequisites
- Xcode (the full app, for the Metal toolchain and Swift runtime) and `cmake`.
- Rust stable (`rustup`) and Node.js 22.6 or newer.
- An existing `Hello.app` to take the runtime frameworks (ONNX Runtime, Moonshine and Sparkle)
  from: install the latest [release](https://github.com/dhruba-datta/hello/releases) first.
  Set `SOURCE_APP` if it isn't in `/Applications`.

### Build and test
```sh
export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
export MACOSX_DEPLOYMENT_TARGET=15.0
node sdk/commands/build.mjs        # builds the Voice Commands kit used by the tests
cargo build --release
cargo test --release
```

### Sign
macOS keeps permissions only for apps with a stable signature. Create a local signing
certificate once; it stays in your login keychain:
```sh
./setup-signing.sh
```
`package-hello.sh` uses the "Hello Local Signing" certificate automatically. Set
`SIGN_IDENTITY` to use a different one.

### Package and install
```sh
./package-hello.sh /tmp/hello-build        # makes /tmp/hello-build/Hello.app, signed
osascript -e 'quit app "Hello"'
mv /Applications/Hello.app ~/.Trash/
ditto /tmp/hello-build/Hello.app /Applications/Hello.app
open /Applications/Hello.app
```

## Releasing

Releases are made by the maintainer and published on this repository's
[Releases](https://github.com/dhruba-datta/hello/releases) page. Each release has one asset,
`Hello.dmg`, so `releases/latest/download/Hello.dmg` always points at the newest version.

1. Bump `CFBundleShortVersionString` and `CFBundleVersion` (the update system compares this one)
   in `app/Info.plist`, and `APP_VERSION` in `src/app_window.rs`.
2. Write the changes, one per line, in a text file.
3. Build, sign and package. Updates are signed with an Ed25519 key whose public half is
   `SUPublicEDKey` in `app/Info.plist`; the private key never enters this repository.
   ```sh
   SPARKLE_KEY=<private key .pem> SIGN_IDENTITY="Hello Local Signing" \
     RELEASE_NOTES=notes.txt ./release-hello.sh /tmp/hello-release
   ```
   This makes `Hello.dmg` and `appcast.xml` (the update feed) and uploads nothing.
4. Publish the disk image first, so the feed never points at a missing file:
   ```sh
   gh release create v<version> /tmp/hello-release/Hello.dmg --title "Hello <version>" \
     --notes-file notes.txt
   ```
5. Copy `/tmp/hello-release/appcast.xml` to `website/appcast.xml`, update the version line in
   `website/index.html`, and publish the website (below). Installed copies see the update
   within a day.

## Website

[hello.minutecampus.com](https://hello.minutecampus.com) is the plain HTML, CSS and JavaScript
in [`website/`](website/): no build step, no dependencies, no tracking. It also serves the
update feed (`appcast.xml`) and redirects `/download` to the latest `Hello.dmg`.

```sh
npx --yes serve@14.2.4 -l 4321 website     # preview at http://localhost:4321
cd website && npx --yes wrangler@4 deploy  # publish (maintainer only)
```

## Project layout

```text
src/                      Rust source (one crate, binary "voice-control")
  app_window.rs           Main window and every settings pane
  dictation*.rs           Recording, the indicator (with its Metal shader), dictation pipeline
  recognition.rs          Shortcuts and the dictation listener
  parakeet.rs             Model runtime, language routing, Bangla + English mixing
  transcription*.rs       Model catalog, downloads and transcription service
  smart_editing.rs        Filler removal, "scratch that", lists, line breaks, Bangla digits
  dictionary.rs           Personal dictionary: hints, corrections and snippets
  typing.rs               Typing suggestions: watches typing, learns, suggests; typing_model.rs is the
                          word model, typing_ai.rs the grammar check and Finish my sentence, and
                          typing_overlay.rs the panel at the caret
  notice.rs               Short notices (paste check, secure input)
  meeting*.rs             Notetaker: detection, recording, transcripts
  meeting_context.rs      Where a meeting is (platform, app, profile, link)
  calendar.rs             Calendar matching
  speakers.rs             On-device speaker separation and recognition
  language_samples.rs     Optional "Help tune Bangla" recordings
  history.rs              History, Home and Insights statistics
  commands.rs             Voice commands
app/                      Info.plist and entitlements
native/                   Permission guide (Objective-C)
resources/                Sounds
branding/                 App and menu bar icons, and the script that draws them
website/                  The website, update feed and download redirect
sdk/commands/             TypeScript kit for custom Voice Commands
scripts/                  Developer setup scripts
package-hello.sh          Builds and signs Hello.app
release-hello.sh          Makes Hello.dmg and the update appcast
setup-signing.sh          Creates the local signing certificate
```

## Troubleshooting

- **The shortcut does nothing:** check System Settings → Privacy & Security → Input Monitoring
  and Accessibility. After rebuilding, sign with the same certificate, or macOS forgets the
  permission.
- **Hello is missing from Spotlight after reinstalling:** old copies in the Trash can confuse
  Launch Services. Empty the Trash, or run `lsregister -u <old copy>` and
  `lsregister -f -R /Applications/Hello.app` (`lsregister` is in
  `/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/`).
- **Logs:** `~/Library/Application Support/voice-control/logs/process.log`.

## Contributing

Bug reports, ideas and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) and
[ARCHITECTURE.md](ARCHITECTURE.md) first. Report security problems privately (see
[SECURITY.md](SECURITY.md)).

## License

Hello is made by [Minute Campus](https://minutecampus.com) and released under the
[MIT License](LICENSE). Third-party components and their licenses
are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
