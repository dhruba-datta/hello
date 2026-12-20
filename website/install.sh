#!/bin/sh
# Install Hello, the free and open-source dictation app for Mac:
#
#   curl -fsSL https://hello.minutecampus.com/install.sh | sh
#
# What it does, step by step:
#   1. Checks the Mac: Apple silicon and macOS 15 or later.
#   2. Downloads the latest Hello.dmg from Hello's GitHub releases.
#   3. Checks that the app inside is signed with Hello's own certificate. Anything else is
#      refused and nothing on the Mac changes.
#   4. Quits Hello if it is running and replaces the app in /Applications. The old copy is put
#      back if anything goes wrong. Your settings, history and models are kept.
#   5. Opens Hello. Its setup asks for the Microphone, Input Monitoring and Accessibility.
#
# Files that Terminal downloads aren't marked as coming from the internet, so macOS opens
# Hello without the "Apple could not verify" message. If an older download left that mark on
# Hello, step 4 removes it, only from Hello and only after the check in step 3.
#
# The source of this script and of Hello: https://github.com/dhruba-datta/hello
#
# Options (environment variables):
#   HELLO_INSTALL_DIR  folder to install into (default /Applications)
#   HELLO_NO_OPEN=1    don't open Hello at the end
#   HELLO_DMG_FILE     install from a Hello.dmg already on this Mac instead of downloading

set -eu

DMG_URL="https://hello.minutecampus.com/download"
INSTALL_DIR="${HELLO_INSTALL_DIR:-/Applications}"
BUNDLE_ID="app.hello.dictation"
# Hello's signing certificate ("Hello Local Signing"), as codesign names it. Every release
# and every update is signed with it.
CERT_ROOT="8af5edbf24852622239f88b82f0cd948eb9c7aa0"
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"

say() { printf '%s\n' "$*"; }
step() { printf '\n==> %s\n' "$*"; }
fail() {
  printf '\nHello was not installed: %s\n' "$*" >&2
  exit 1
}

# 1. The Mac.
[ "$(uname -s)" = "Darwin" ] || fail "this installer is for macOS."
[ "$(uname -m)" = "arm64" ] || fail "Hello needs a Mac with Apple silicon (M1 or later)."
major=$(sw_vers -productVersion | cut -d. -f1)
[ "$major" -ge 15 ] 2>/dev/null || fail "Hello needs macOS 15 or later. This Mac has $(sw_vers -productVersion)."

work=$(mktemp -d "${TMPDIR:-/tmp}/hello-install.XXXXXX")
mount="$work/volume"
cleanup() {
  if [ -d "$mount" ]; then
    hdiutil detach -quiet "$mount" 2>/dev/null || hdiutil detach -quiet -force "$mount" 2>/dev/null || true
  fi
  # A copy moved aside with sudo belongs to root.
  if [ -n "${use_sudo:-}" ] && [ -e "$work/previous" ]; then
    sudo rm -rf "$work/previous"
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# 2. The download.
dmg="$work/Hello.dmg"
if [ -n "${HELLO_DMG_FILE:-}" ]; then
  step "Using $HELLO_DMG_FILE"
  cp "$HELLO_DMG_FILE" "$dmg" || fail "couldn't read $HELLO_DMG_FILE."
else
  step "Downloading Hello (about 40 MB)"
  curl -fL --proto '=https' --tlsv1.2 --retry 2 --progress-bar -o "$dmg" "$DMG_URL" \
    || fail "the download didn't work. Check the internet connection and try again."
fi

# 3. The check.
step "Checking that this is Hello, signed by its maker"
mkdir "$mount"
hdiutil attach -quiet -nobrowse -readonly -noautoopen -mountpoint "$mount" "$dmg" \
  || fail "the download isn't a disk image Hello can open. Try again."
source_app="$mount/Hello.app"
[ -d "$source_app" ] || fail "Hello.app isn't in the download."
requirement="identifier \"$BUNDLE_ID\" and certificate root = H\"$CERT_ROOT\""
codesign --verify --deep --strict -R="$requirement" "$source_app" 2>/dev/null \
  || fail "the app in the download isn't signed by Hello's maker, so it was refused. Nothing on this Mac was changed."
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$source_app/Contents/Info.plist" 2>/dev/null || echo "?")
say "Hello $version, signature checked."

# 4. The install.
target="$INSTALL_DIR/Hello.app"
use_sudo=""
mkdir -p "$INSTALL_DIR" 2>/dev/null || true
if [ ! -w "$INSTALL_DIR" ]; then
  say "Copying into $INSTALL_DIR needs your Mac password."
  use_sudo="sudo"
fi

running=$(pgrep -f "^$target/Contents/MacOS/" 2>/dev/null || true)
if [ -n "$running" ]; then
  step "Quitting the Hello that is running"
  osascript -e "tell application id \"$BUNDLE_ID\" to quit" >/dev/null 2>&1 || true
  tries=0
  while pgrep -f "^$target/Contents/MacOS/" >/dev/null 2>&1 && [ $tries -lt 20 ]; do
    sleep 0.25
    tries=$((tries + 1))
  done
  pkill -f "^$target/Contents/MacOS/" 2>/dev/null || true
  sleep 0.5
fi

step "Installing Hello $version in $INSTALL_DIR"
old="$work/previous/Hello.app"
if [ -e "$target" ]; then
  # The old copy waits here until the new one is in place, then goes with the rest of the
  # download. (A spare copy in the Trash can hide Hello from the Apps library.)
  mkdir -p "$work/previous"
  "$LSREGISTER" -u "$target" >/dev/null 2>&1 || true
  $use_sudo mv "$target" "$old" || fail "couldn't move the old Hello out of the way."
fi
if ! $use_sudo ditto "$source_app" "$target"; then
  $use_sudo rm -rf "$target"
  [ -e "$old" ] && $use_sudo mv "$old" "$target" && "$LSREGISTER" -f "$target" >/dev/null 2>&1
  fail "couldn't copy Hello into $INSTALL_DIR. The old Hello is still there."
fi
if [ -n "$use_sudo" ]; then
  sudo chown -R "$(id -u):$(id -g)" "$target" 2>/dev/null || true
fi
# Only Hello, only after the check above: no "downloaded from the internet" mark.
$use_sudo xattr -dr com.apple.quarantine "$target" 2>/dev/null || true
# So it shows in the Apps library and in Spotlight at once.
"$LSREGISTER" -f "$target" >/dev/null 2>&1 || true

# The new copy must pass the same check where it now lives.
if ! codesign --verify --deep --strict -R="$requirement" "$target" 2>/dev/null; then
  $use_sudo rm -rf "$target"
  [ -e "$old" ] && $use_sudo mv "$old" "$target" && "$LSREGISTER" -f "$target" >/dev/null 2>&1
  fail "the installed copy didn't pass the signature check, so the old Hello was put back. Please report this at https://github.com/dhruba-datta/hello/issues"
fi

say "Installed: $target"

# Other copies of Hello that macOS knows about (in the Trash, Downloads, an opened Hello.dmg,
# an old folder) can make the Apps library show none at all, while search still finds one.
# They are taken off macOS's list of apps; the files themselves are left alone.
others=$("$LSREGISTER" -dump 2>/dev/null | awk -v id="$BUNDLE_ID" '
  /^path:/ { sub(/^path:[ ]*/, ""); sub(/ \(0x[0-9a-f]+\)$/, ""); path = $0 }
  /^identifier:/ { if ($2 == id && path != "") print path; path = "" }
' | sort -u | grep -v -x -F "$target" || true)
if [ -n "$others" ]; then
  step "Removing other copies of Hello from the list of apps"
  in_trash=""
  printf '%s\n' "$others" | while IFS= read -r other; do
    "$LSREGISTER" -u "$other" >/dev/null 2>&1 || true
    say "  $other"
  done
  case "$others" in *"/.Trash/"*) in_trash=1 ;; esac
  "$LSREGISTER" -f "$target" >/dev/null 2>&1 || true
  say "Hello in $INSTALL_DIR is now the only one in the Apps library."
  if [ -n "$in_trash" ]; then
    say "Some of these are in the Trash. Empty the Trash, or macOS may list them again."
  fi
  if printf '%s\n' "$others" | grep -q '^/Volumes/'; then
    say "Eject the Hello disk in Finder if it is still open."
  fi
fi

# 5. Open it.
if [ "${HELLO_NO_OPEN:-}" != "1" ]; then
  step "Opening Hello"
  open "$target" || say "Open Hello from $INSTALL_DIR."
fi

cat <<'EOF'

Hello is installed. Next, in Hello's setup:
  1. Allow the Microphone, Input Monitoring and Accessibility when Hello asks.
     macOS only lets you turn these on yourself; Hello shows an Allow button for each.
  2. Download a speech model (English is 730 MB, once).
  3. Click in any text field, hold Option, speak, and let go.

Updates install from inside Hello. To remove it, move Hello from Applications to the Trash.
EOF
