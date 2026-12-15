#!/usr/bin/env bash
# One-time Automation setup for `make eval` (`make setup-evals`). Opt-in: nothing else runs this.
#
# The eval checks and per-row setups script Safari, Notes, Mail, Calendar, Music, Finder, TextEdit,
# Numbers and System Events with osascript. The first call to each raises a macOS Automation
# prompt. Those prompts come from your terminal app (the one running this script), not from
# Wingsuit.app, and they must not appear in the middle of a run. This script raises all of them
# here, once, while you are at the keyboard, and prints what it is about to do before each one.
# On success it writes a marker; `make eval` refuses to start without it.
#
#   scripts/setup-evals.sh            ask for each permission (needs a person at the keyboard)
#   scripts/setup-evals.sh --dry-run  say what it would do; change nothing (make setup-evals-check)
#   scripts/setup-evals.sh --check    exit 0 if setup was recorded, 1 if not (make evals-ready)
set -euo pipefail

MARKER="$HOME/Library/Application Support/Wingsuit/evals-setup-ok"

# Every app that an eval script drives. eval_data.rs checks this list covers all of them.
APPS=("Safari" "Notes" "Mail" "Calendar" "Music" "Finder" "TextEdit" "Numbers" "System Events")

mode=run
case "${1:-}" in
  "") ;;
  --dry-run) mode=dry ;;
  --check) mode=check ;;
  -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
  *) echo "unknown argument: $1" >&2; exit 2 ;;
esac

if [[ $mode == check ]]; then
  if [[ -f "$MARKER" ]]; then
    exit 0
  fi
  echo "make eval needs a one-time step first: run  make setup-evals" >&2
  echo "(it asks macOS for the Automation permissions the eval checks use; see docs/onboarding.md)" >&2
  exit 1
fi

say() { printf '    %s\n' "$*"; }

if [[ $mode == dry ]]; then
  echo "setup-evals (dry run): nothing will be changed."
else
  echo "setup-evals: asking macOS for the Automation permissions the evals need."
fi
echo "The prompts come from your terminal app, not from Wingsuit.app. They are only needed for"
echo "make eval. Each app below is launched in the background if it is not already running."
echo

total=$(( ${#APPS[@]} + 1 ))
failed=()
n=0

if [[ $mode == run ]]; then
  if [[ ! -t 0 ]]; then
    echo "This step needs you at the keyboard to click Allow. Run it from a terminal." >&2
    exit 1
  fi
  read -r -p "Press Return to start (Ctrl-C to cancel): " _
fi

for app in "${APPS[@]}"; do
  n=$((n + 1))
  printf '[%s/%s] %s\n' "$n" "$total" "$app"
  if [[ $mode == dry ]]; then
    say "would ask: allow your terminal to control $app (reads its name only)"
    continue
  fi
  say "about to ask macOS for permission to control $app. Click OK or Allow in the dialog."
  if osascript -e "tell application \"$app\" to get name" >/dev/null 2>&1; then
    say "ok"
  else
    say "not granted (or $app could not start)"
    failed+=("$app")
  fi
done

n=$((n + 1))
printf '[%s/%s] Accessibility (menus and windows, used by System Events)\n' "$n" "$total"
if [[ $mode == dry ]]; then
  say "would ask: allow your terminal to control this computer with accessibility features"
else
  say "about to ask macOS for Accessibility. Turn your terminal on in Privacy & Security."
  if osascript -e 'tell application "System Events" to get name of every menu bar item of menu bar 1 of process "Finder"' >/dev/null 2>&1; then
    say "ok"
  else
    say "not granted"
    failed+=("Accessibility")
  fi
fi

echo
if [[ $mode == dry ]]; then
  say "would record: $MARKER"
  exit 0
fi
if ((${#failed[@]})); then
  echo "Not recorded. Still missing: ${failed[*]}" >&2
  echo "Open System Settings > Privacy & Security > Automation (and Accessibility), turn your" >&2
  echo "terminal on for each, then run  make setup-evals  again." >&2
  exit 1
fi
mkdir -p "$(dirname "$MARKER")"
printf 'ok %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" > "$MARKER"
echo "Recorded: $MARKER"
echo "make eval can start now."
