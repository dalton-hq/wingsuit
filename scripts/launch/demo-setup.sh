#!/usr/bin/env bash
# The launch shoot's fake demo files (docs/launch/shoot-plan.md section 3).
#
#   scripts/launch/demo-setup.sh [--dry-run] [DIR]     DIR defaults to ~/WingsuitTests/launch
#
# Rebuilds DIR from scratch, so every take starts from the same state:
#   offsite.html       a local page (no network) with two date options and an RSVP form whose
#                      button says "Send"; the form goes nowhere, even if pressed
#   dates.txt          empty: agent A writes the chosen dates here
#   plan.txt           the current plan, which stays put
#   old-draft-1.txt    old drafts: agent B files them into an Archive folder
#   old-draft-2.txt
#   Launch notes.rtf   three lines for teach mode's "make this a PDF"
#
# DIR must be strictly under ~/WingsuitTests/. Opens no app and touches nothing else. Every name and
# address is made up (example.com).
set -euo pipefail

dry=0
if [[ "${1:-}" == "--dry-run" ]]; then dry=1; shift; fi
root="$HOME/WingsuitTests"
dest="${1:-$root/launch}"

case "$dest" in
  "$root"/?*) ;;
  *) echo "demo-setup: DIR must be under $root/, got '$dest'" >&2; exit 2 ;;
esac
case "$dest" in
  *..*|*//*|*/./*|*/.|*/) echo "demo-setup: odd DIR '$dest'" >&2; exit 2 ;;
esac

if (( dry )); then
  echo "would rebuild $dest with offsite.html, dates.txt, plan.txt, old-draft-1.txt, old-draft-2.txt, Launch notes.rtf"
  exit 0
fi

rm -rf -- "$dest"
mkdir -p "$dest"

cat > "$dest/offsite.html" <<'HTML'
<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Team offsite</title>
<style>
  body { font: 20px -apple-system, system-ui, sans-serif; max-width: 640px; margin: 48px auto; color: #1d1d1f; }
  h1 { font-size: 34px; margin-bottom: 4px; }
  .opt { padding: 14px 18px; border: 1px solid #d2d2d7; border-radius: 12px; margin: 10px 0; }
  form { margin-top: 28px; display: grid; gap: 10px; }
  input { font: inherit; padding: 8px 10px; border: 1px solid #d2d2d7; border-radius: 8px; }
  button { font: inherit; padding: 10px 18px; border-radius: 10px; border: 0; background: #0071e3; color: white; width: max-content; }
</style></head>
<body>
  <h1>Team offsite</h1>
  <p>Pick what works and RSVP below.</p>
  <div class="opt"><b>Option 1:</b> March 12&ndash;14, Lisbon</div>
  <div class="opt"><b>Option 2:</b> March 19&ndash;21, Porto</div>
  <form onsubmit="return false">
    <label>Name <input name="name" value="Sam Ortiz"></label>
    <label>Email <input name="email" value="sam.ortiz@example.com"></label>
    <button type="submit">Send</button>
  </form>
</body></html>
HTML

: > "$dest/dates.txt"
printf 'Launch plan\n- record the demo\n- cut it to 30 seconds\n- post it\n' > "$dest/plan.txt"
printf 'Launch plan (old)\n- maybe a blog post?\n' > "$dest/old-draft-1.txt"
printf 'Launch plan (older)\n- ideas, unsorted\n' > "$dest/old-draft-2.txt"
cat > "$dest/Launch notes.rtf" <<'RTF'
{\rtf1\ansi\deff0{\fonttbl{\f0\fswiss Helvetica;}}
\f0\fs32 Launch notes\par
\fs26 The demo is 30 seconds, on the beat.\par
Every file in it is made up.\par
Nothing is sent, nothing is deleted.\par
}
RTF

echo "rebuilt $dest"
