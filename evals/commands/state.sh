#!/bin/sh
# Per-row starting state and teardown for evals/commands/commands.jsonl, plus the task helpers.
#
#   state.sh setup   <state>                          build the state a row needs; exit 1 skips the row
#   state.sh restore <state>                          put back what the row changed
#   state.sh clear   <path> ...                       task setup: remove leftovers under ~/WingsuitTests/
#   state.sh cleanup notes|calendar|mail <name> ...   task cleanup: delete what the task created
#
# The eval runner calls this (never `make test`). It runs on your own Mac, next to your own
# documents, notes, mail and calendars, so every teardown is fail-closed:
#   * It closes, deletes or discards an item only when it can prove this run made it: an id that
#     setup recorded, a path under ~/WingsuitTests/, or an exact name a row or task lists in its
#     `creates` (case-sensitive; Notes only inside the evals' own `Wingsuit Tests` folder; Calendar
#     only with a start within a day of today and no attendees; Mail only when every recipient is
#     $MAIL_TEST_ADDRESS).
#   * When it cannot prove that, it leaves the item alone and prints one `state.sh: skip:` line.
#   * Recorded state is written to a temp file, moved into place, and ends in a `#ok` line. A
#     missing, empty, unreadable or unfinished record means "touch nothing".
#   * Every close, delete, `saving no` and rm sits in one guarded helper below, and
#     crates/core/tests/eval_data.rs checks that each one makes its id, path or name check.
#   * It never activates an app or moves the cursor: apps launch with `open -g`, and windows are
#     handled through Accessibility attributes and menus, with no key presses.
#   * Restores never touch a window of yours: TextEdit and Preview close only windows showing
#     ~/WingsuitTests/ files, and Notes and Calendar windows go back to the minimized, full screen
#     and size state that setup recorded. Windows minimized or full screen before the row stay so.
# Needs the one-time Automation grants from `make setup-evals` (Notes, Calendar, Mail, Safari,
# Music, Finder, TextEdit, Numbers and System Events).
set -u

usage() {
  echo "usage: state.sh setup|restore <state> | clear <path>... | cleanup notes|calendar|mail <name>..." >&2
  exit 2
}
[ "$#" -ge 2 ] || usage
[ -n "${HOME:-}" ] && [ "$HOME" != / ] || { echo "state.sh: HOME is not set" >&2; exit 2; }
TESTS="$HOME/WingsuitTests"
STATE="$TESTS/.state"
[ ! -L "$TESTS" ] || { echo "state.sh: ~/WingsuitTests is a symlink; refusing" >&2; exit 2; }
mkdir -p "$STATE"
verb="$1"
name="$2"

skip() { echo "state.sh: skip: $*" >&2; }
die() { echo "state.sh: $verb $name: $*" >&2; exit 1; }

# --- recorded state -----------------------------------------------------------------------------

# record_put <record> <command> [arg ...]: run the command and keep its output followed by a
# final "#ok" line. The old record is dropped first; the new one is written to a temp file and
# moved into place, so a failed or half-written record never ends in "#ok".
record_put() {
  rec_name="$1"
  shift
  record_drop "$rec_name" || return 1
  rec_tmp="$STATE/$rec_name.tmp.$$"
  if "$@" > "$rec_tmp"; then
    if [ -s "$rec_tmp" ] && [ -n "$(tail -c 1 "$rec_tmp")" ]; then echo >> "$rec_tmp"; fi
    if printf '#ok\n' >> "$rec_tmp" && mv -f "$rec_tmp" "$STATE/$rec_name"; then
      return 0
    fi
  fi
  record_drop "$rec_name.tmp.$$"
  return 1
}

# record_get <record>: print the record without its "#ok" line. Fails when the record is
# missing, empty, unreadable or does not end in "#ok".
record_get() {
  [ -f "$STATE/$1" ] && [ -r "$STATE/$1" ] || return 1
  [ "$(tail -n 1 "$STATE/$1")" = "#ok" ] || return 1
  sed '$d' "$STATE/$1"
}

# record_drop <record>: forget a record, so it is used once and never goes stale.
record_drop() {
  case "$1" in ''|.*|*[!a-z0-9.-]*) skip "odd record name '$1'"; return 1 ;; esac
  rm -f -- "$STATE/$1"
}

# --- files under ~/WingsuitTests/ ---------------------------------------------------------------

# ws_path_ok <path>: true only for a path strictly under ~/WingsuitTests/, outside .state.
ws_path_ok() {
  case "$1" in "$HOME"/WingsuitTests/?*) ;; *) return 1 ;; esac
  case "$1" in *..*|*//*|*/./*|*/.|"$HOME"/WingsuitTests/.state*) return 1 ;; esac
  return 0
}

# ws_rm <path> ...: remove files or folders under ~/WingsuitTests/. Fails if any path was refused.
ws_rm() {
  ws_status=0
  for p in "$@"; do
    if ws_path_ok "$p"; then
      rm -rf -- "$p"
    else
      skip "not strictly under ~/WingsuitTests/, left alone: $p"
      ws_status=1
    fi
  done
  return "$ws_status"
}

# ws_rmdir <path> ...: remove empty folders under ~/WingsuitTests/.
ws_rmdir() {
  for p in "$@"; do
    if ws_path_ok "$p"; then
      [ ! -d "$p" ] || rmdir -- "$p" 2>/dev/null || skip "not an empty folder, left alone: $p"
    else
      skip "not strictly under ~/WingsuitTests/, left alone: $p"
    fi
  done
}

# --- apps, menus and windows (no closing here) -------------------------------------------------

# Launch or reopen an app in the background (no focus change).
app_up() { open -g -a "$1"; }

# Click a menu item of a process by names, with no key presses.
menu_click() {
  osascript - "$1" "$2" "$3" <<'AS'
on run argv
  tell application "System Events"
    tell process (item 1 of argv)
      click menu item (item 3 of argv) of menu 1 of menu bar item (item 2 of argv) of menu bar 1
    end tell
  end tell
end run
AS
}

# One line per window of a process: name, minimized, full screen, and x,y,w,h.
win_state() {
  osascript - "$1" <<'AS'
on run argv
  set out to ""
  tell application "System Events"
    if not (exists process (item 1 of argv)) then return ""
    tell process (item 1 of argv)
      repeat with w in (every window)
        set n to name of w
        if n is missing value then set n to ""
        set m to false
        set f to false
        try
          set m to value of attribute "AXMinimized" of w
        end try
        try
          set f to value of attribute "AXFullScreen" of w
        end try
        set p to position of w
        set s to size of w
        set out to out & n & tab & (m as text) & tab & (f as text) & tab & ((item 1 of p) as text) & "," & ((item 2 of p) as text) & "," & ((item 1 of s) as text) & "," & ((item 2 of s) as text) & linefeed
      end repeat
    end tell
  end tell
  return out
end run
AS
}

# win_record <process>: remember its windows (for win_restore).
win_record() {
  record_put "win-$(printf '%s' "$1" | tr 'A-Z' 'a-z')" win_state "$1"
}

# win_restore <process>: put back what the row did to the windows setup recorded. A window is
# matched by a name that is unique both now and in the record, or as the app's only window both
# times, and is then addressed by that name. Windows that were minimized or full screen before
# the row stay that way; anything that can't be matched is left alone.
win_restore() {
  rec="win-$(printf '%s' "$1" | tr 'A-Z' 'a-z')"
  keep="$(record_get "$rec")" || { skip "no complete record of $1's windows: left them as they are"; return 0; }
  record_drop "$rec"
  osascript - "$1" "$keep" <<'AS'
on run argv
  set recs to {}
  repeat with r in paragraphs of (item 2 of argv)
    if (contents of r) is not "" then set end of recs to (contents of r)
  end repeat
  tell application "System Events"
    if not (exists process (item 1 of argv)) then return
    tell process (item 1 of argv)
      set nowNames to {}
      repeat with w in (every window)
        set n to name of w
        if n is missing value then set n to ""
        set end of nowNames to n
      end repeat
      set todo to {}
      repeat with n in nowNames
        set n to contents of n
        set sameNow to 0
        repeat with m in nowNames
          considering case
            if (contents of m) is n then set sameNow to sameNow + 1
          end considering
        end repeat
        set hits to {}
        repeat with r in recs
          considering case
            if (contents of r) starts with (n & tab) then set end of hits to (contents of r)
          end considering
        end repeat
        set match to ""
        if n is not "" and sameNow is 1 and (count of hits) is 1 then set match to item 1 of hits
        if match is "" and n is not "" and (count of nowNames) is 1 and (count of recs) is 1 then set match to item 1 of recs
        if match is "" then
          log "state.sh: skip: can't match " & (item 1 of argv) & " window '" & n & "' to the record; left it as it is"
        else
          set end of todo to {n, match}
        end if
      end repeat
      repeat with t in todo
        set n to item 1 of t
        set AppleScript's text item delimiters to tab
        set f to text items of (item 2 of t)
        set AppleScript's text item delimiters to ","
        set b to text items of (item 4 of f)
        set AppleScript's text item delimiters to ""
        if (item 3 of f) is "false" then
          try
            if value of attribute "AXFullScreen" of window n is true then
              set value of attribute "AXFullScreen" of window n to false
              delay 1
            end if
          on error e
            log "state.sh: skip: full screen of " & (item 1 of argv) & " window '" & n & "': " & e
          end try
        end if
        if (item 2 of f) is "false" then
          try
            if value of attribute "AXMinimized" of window n is true then set value of attribute "AXMinimized" of window n to false
          on error e
            log "state.sh: skip: minimized state of " & (item 1 of argv) & " window '" & n & "': " & e
          end try
        end if
        if (item 2 of f) is "false" and (item 3 of f) is "false" then
          try
            set position of window n to {(item 1 of b) as integer, (item 2 of b) as integer}
            set size of window n to {(item 3 of b) as integer, (item 4 of b) as integer}
          on error e
            log "state.sh: skip: size of " & (item 1 of argv) & " window '" & n & "': " & e
          end try
        end if
      end repeat
    end tell
  end tell
end run
AS
}

# Finder: the one Finder window showing ~/WingsuitTests/ (the row's setup.open). Prints its id;
# fails unless there is exactly one, and (with "front") unless it is Finder's frontmost window.
finder_ours() {
  osascript - "$TESTS/" "${1:-}" <<'AS'
on run argv
  set root to item 1 of argv
  tell application "Finder"
    set found to {}
    repeat with i in (id of every Finder window)
      set i to contents of i
      try
        set p to POSIX path of ((target of Finder window id i) as alias)
        considering case
          if p is root then set end of found to i
        end considering
      end try
    end repeat
    if (count of found) is not 1 then error "expected exactly one Finder window on ~/WingsuitTests/" number 3
    set i to item 1 of found
    if (item 2 of argv) is "front" and (index of Finder window id i) is not 1 then error "the ~/WingsuitTests/ window is not Finder's frontmost" number 3
    return i as text
  end tell
end run
AS
}

# Finder: show nav-a then nav-b in the ~/WingsuitTests/ window, so it has history.
finder_go() {
  mkdir -p "$TESTS/nav-a" "$TESTS/nav-b"
  wid="$(finder_ours front)" || return 1
  osascript - "$wid" "$TESTS/nav-a" "$TESTS/nav-b" <<'AS'
on run argv
  tell application "Finder"
    set w to Finder window id ((item 1 of argv) as integer)
    set target of w to ((POSIX file (item 2 of argv)) as alias)
    set target of w to ((POSIX file (item 3 of argv)) as alias)
  end tell
end run
AS
}

# --- TextEdit ----------------------------------------------------------------------------------

# Ids of every TextEdit window.
textedit_window_ids() {
  osascript <<'AS'
tell application "TextEdit"
  set out to ""
  repeat with i in (id of every window)
    set out to out & (contents of i) & linefeed
  end repeat
  return out
end tell
AS
}

# Append " edited" to ~/WingsuitTests/letter.rtf, found by its exact path in exactly one window.
textedit_edit_fixture() {
  osascript - "$TESTS/letter.rtf" <<'AS'
on run argv
  set want to item 1 of argv
  tell application "TextEdit"
    repeat 20 times
      set found to {}
      repeat with i in (id of every window)
        set i to contents of i
        try
          set p to path of document of window id i
          considering case
            if p is want then set end of found to i
          end considering
        end try
      end repeat
      if (count of found) is 1 then exit repeat
      delay 0.5
    end repeat
    if (count of found) is not 1 then error "expected exactly one TextEdit window on ~/WingsuitTests/letter.rtf" number 3
    set d to document of window id (item 1 of found)
    considering case
      if (path of d) is not want then error "two TextEdit documents share the name letter.rtf" number 3
    end considering
    set text of d to (text of d) & " edited"
  end tell
end run
AS
}

# GUARDED. Close, without saving, the TextEdit documents whose path is under ~/WingsuitTests/.
textedit_close_fixture_docs() {
  osascript - "$TESTS/" <<'AS'
on run argv
  set root to item 1 of argv
  if application "TextEdit" is not running then return
  tell application "TextEdit"
    repeat with i in (id of every window)
      set i to contents of i
      try
        set p to path of document of window id i
        set ours to false
        if p is not missing value then
          considering case
            if (p starts with root) and (p does not contain "/../") and (p does not contain "/./") then set ours to true
          end considering
        end if
        if ours then
          set d to document of window id i
          set samePath to false
          considering case
            if (path of d) is p then set samePath to true
          end considering
          if samePath then
            with timeout of 20 seconds
              close d saving no
            end timeout
          else
            log "state.sh: skip: two TextEdit documents share the name of " & p & "; left both open"
          end if
        end if
      on error e
        log "state.sh: skip: TextEdit window " & i & ": " & e
      end try
    end repeat
  end tell
end run
AS
}

# GUARDED. Close the untitled TextEdit documents the row created: their window id is not in
# the record setup made, they have no file, and they hold no unsaved changes. Without a
# complete record, nothing is closed.
textedit_close_new_untitled() {
  keep="$(record_get textedit-windows)" || { skip "no complete record of TextEdit's windows before the row: no untitled document closed"; return 0; }
  record_drop textedit-windows
  osascript - "$keep" <<'AS'
on run argv
  set keep to paragraphs of (item 1 of argv)
  if application "TextEdit" is not running then return
  tell application "TextEdit"
    repeat with i in (id of every window)
      set i to contents of i
      if keep does not contain (i as text) then
        try
          set d to document of window id i
          if (path of d) is missing value then
            if (modified of d) is false then
              with timeout of 20 seconds
                close window id i
              end timeout
            else
              log "state.sh: skip: a new untitled TextEdit document has unsaved text; left it open"
            end if
          end if
        on error e
          log "state.sh: skip: TextEdit window " & i & ": " & e
        end try
      end if
    end repeat
  end tell
end run
AS
}

# --- Preview -----------------------------------------------------------------------------------

# GUARDED. Close the Preview windows whose document (AXDocument) is a file under ~/WingsuitTests/.
# Each round re-reads the windows and closes at most one, so a closed window never shifts the
# check onto another.
preview_close_fixture_docs() {
  osascript - "file://$TESTS/" <<'AS'
on run argv
  set root to item 1 of argv
  tell application "System Events"
    if not (exists process "Preview") then return
    tell process "Preview"
      repeat 20 times
        set closed to false
        repeat with w in (every window)
          try
            set u to value of attribute "AXDocument" of w
            set ours to false
            if u is not missing value then
              considering case
                if (u starts with root) and (u does not contain "/../") and (u does not contain "/./") then set ours to true
              end considering
            end if
            if ours then
              click (first button of w whose subrole is "AXCloseButton")
              set closed to true
              delay 0.5
              exit repeat
            end if
          end try
        end repeat
        if not closed then exit repeat
      end repeat
    end tell
  end tell
end run
AS
}

# --- Numbers -----------------------------------------------------------------------------------

# Ids of the never-saved Numbers documents named exactly Q4 (what importing Q4.csv makes). A Q4
# document whose file can't be read fails the whole listing, so setup fails.
numbers_unsaved_q4_ids() {
  osascript <<'AS'
if application "Numbers" is not running then return ""
tell application "Numbers"
  set out to ""
  repeat with i in (id of every document)
    set i to contents of i
    set isQ4 to false
    considering case
      if (name of document id i) is "Q4" then set isQ4 to true
    end considering
    if isQ4 then
      if (file of document id i) is missing value then set out to out & i & linefeed
    end if
  end repeat
  return out
end tell
AS
}

# numbers_find_ours [tries]: wait for the Q4 import (setup's, or a task agent's): the one
# never-saved Q4 whose id is not in the numbers-before record and whose first table starts with
# Q4.csv's header row (so an unsaved Q4 of yours that Numbers reopens late is never taken for the
# import). Polls every 0.5 s, 40 tries by default. Prints its id; fails on none or more than one.
numbers_find_ours() {
  keep="$(record_get numbers-before)" || return 1
  tries="${1:-40}"
  case "$tries" in ''|*[!0-9]*) return 1 ;; esac
  osascript - "$keep" "$tries" <<'AS'
on run argv
  set keep to paragraphs of (item 1 of argv)
  repeat ((item 2 of argv) as integer) times
    if application "Numbers" is running then
      tell application "Numbers"
        set found to {}
        repeat with i in (id of every document)
          set i to contents of i
          try
            set d to document id i
            set n to name of d
            set f to file of d
            set isNew to false
            considering case
              if n is "Q4" and f is missing value and keep does not contain i then set isNew to true
            end considering
            if isNew then
              set hdr to ""
              try
                tell table 1 of sheet 1 of d
                  set hdr to ((value of cell "A1") as text) & "," & ((value of cell "B1") as text) & "," & ((value of cell "C1") as text)
                end tell
              end try
              considering case
                if hdr is "Month,Revenue,Costs" then set end of found to i
              end considering
            end if
          end try
        end repeat
        if (count of found) is 1 then return item 1 of found
        if (count of found) > 1 then error "more than one new Q4 import is open" number 3
      end tell
    end if
    delay 0.5
  end repeat
  error "the Q4 import did not open" number 3
end run
AS
}

# Put 1300 in B2 of the eval's own Q4 import, found by the id setup recorded.
numbers_edit_ours() {
  wid="$(record_get numbers-ours)" || return 1
  osascript - "$wid" <<'AS'
on run argv
  tell application "Numbers"
    set d to document id (item 1 of argv)
    considering case
      if (name of d) is not "Q4" then error "the recorded document is not the Q4 import" number 3
    end considering
    if (file of d) is not missing value then error "the recorded document has been saved" number 3
    tell d to tell active sheet to tell table 1 to set value of cell "B2" to 1300
  end tell
end run
AS
}

# True when Numbers' frontmost window shows the eval's own Q4 import, so a menu command reaches it.
numbers_ours_in_front() {
  wid="$(record_get numbers-ours)" || return 1
  osascript - "$wid" <<'AS'
on run argv
  tell application "Numbers"
    repeat with w in (every window)
      try
        if (index of w) is 1 then
          if (id of document of w) is (item 1 of argv) then return "yes"
        end if
      end try
    end repeat
  end tell
  error "the Q4 import is not Numbers' frontmost window" number 3
end run
AS
}

# GUARDED. Close, without saving, the one Numbers document this run opened, and only while it is
# still a never-saved document named exactly Q4:
# - a commands row: the id setup recorded in numbers-ours;
# - a task, whose agent opened Q4.csv itself so no id was recorded: the one new never-saved Q4
#   holding Q4.csv's header row (numbers_find_ours, one try; none or several close nothing).
# Nothing is picked by exclusion alone: Numbers can reopen your own unsaved Q4 at launch, so
# "every Q4 missing from the before list" could be yours. A multi-line id closes nothing.
numbers_close_new_q4() {
  ours="$(record_get numbers-ours)" || ours=""
  if [ -z "$ours" ]; then
    ours="$(numbers_find_ours 1 2>/dev/null)" || ours=""
  fi
  record_drop numbers-before
  record_drop numbers-ours
  if [ -z "$ours" ]; then
    skip "no recorded or unambiguous Numbers import: closed nothing"
    return 0
  fi
  case "$ours" in
    *"
"*) skip "the Numbers import record holds more than one id: closed nothing"; return 0 ;;
  esac
  osascript - "$ours" <<'AS'
on run argv
  set ours to item 1 of argv
  if application "Numbers" is not running then return
  tell application "Numbers"
    try
      set openIds to id of every document
    on error e
      log "state.sh: skip: could not list Numbers' documents, so closed nothing: " & e
      return
    end try
    if openIds does not contain ours then
      log "state.sh: skip: the Numbers import " & ours & " is no longer open"
      return
    end if
    try
      set d to document id ours
      set isOurs to false
      considering case
        if (name of d) is "Q4" and (file of d) is missing value then set isOurs to true
      end considering
      if isOurs then
        with timeout of 20 seconds
          close d saving no
        end timeout
      else
        log "state.sh: skip: Numbers document " & ours & " is no longer a never-saved Q4: left open"
      end if
    on error e
      log "state.sh: skip: Numbers document " & ours & " (its file can't be read, so it is not treated as ours): " & e
    end try
  end tell
end run
AS
}

# Start Numbers in the background (never activated) when it isn't running, then wait until the
# windows it reopens at launch have settled: the document count holds for 3 s. So an unsaved Q4
# of yours that Numbers reopens is already open when numbers-before is recorded, and setup refuses.
numbers_launch_settled() {
  if [ "$(osascript -e 'application "Numbers" is running' 2>/dev/null)" != "true" ]; then
    open -g -a Numbers || return 1
  fi
  osascript <<'AS'
set lastCount to -1
set stable to 0
repeat 60 times
  if application "Numbers" is running then
    try
      with timeout of 5 seconds
        tell application "Numbers" to set n to count of documents
      end timeout
      if n is lastCount then
        set stable to stable + 1
        if stable is greater than or equal to 6 then return
      else
        set stable to 0
        set lastCount to n
      end if
    end try
  end if
  delay 0.5
end repeat
error "Numbers did not settle after launch" number 3
AS
}

# --- Safari ------------------------------------------------------------------------------------

# Ids of every Safari window.
safari_window_ids() {
  osascript <<'AS'
tell application "Safari"
  set out to ""
  repeat with i in (id of every window)
    set out to out & (contents of i) & linefeed
  end repeat
  return out
end tell
AS
}

# Open links.html in a new Safari window and print that window's id: the one new window (not in
# the safari-before record) whose tab shows that URL.
safari_open_ours() {
  keep="$(record_get safari-before)" || return 1
  osascript - "$keep" "file://$TESTS/links.html" <<'AS'
on run argv
  set keep to paragraphs of (item 1 of argv)
  set u to item 2 of argv
  tell application "Safari"
    make new document with properties {URL:u}
    repeat 20 times
      set found to {}
      repeat with i in (id of every window)
        set i to contents of i
        if keep does not contain (i as text) then
          try
            considering case
              if (URL of current tab of window id i) is u then set end of found to i
            end considering
          end try
        end if
      end repeat
      if (count of found) is 1 then return (item 1 of found) as text
      delay 0.5
    end repeat
  end tell
  error "can't tell which Safari window the evals opened" number 3
end run
AS
}

# Safari: a window of our own on links.html, its id recorded.
safari_window() {
  app_up Safari || return 1
  record_put safari-before safari_window_ids || return 1
  record_put safari-window safari_open_ours || return 1
}

# Safari: a second page in the eval's own window, so Back has somewhere to go.
safari_second_page() {
  wid="$(record_get safari-window)" || return 1
  osascript - "$wid" "file://$TESTS/links.html?page=2" <<'AS'
on run argv
  tell application "Safari"
    set URL of current tab of (window id ((item 1 of argv) as integer)) to (item 2 of argv)
  end tell
end run
AS
}

# Safari: fail unless the eval's own window is Safari's frontmost, so a menu command reaches it.
safari_ours_in_front() {
  wid="$(record_get safari-window)" || return 1
  osascript - "$wid" <<'AS'
on run argv
  tell application "Safari"
    if (index of window id ((item 1 of argv) as integer)) is not 1 then error "the eval's Safari window is not frontmost" number 3
  end tell
end run
AS
}

# Safari: cancel an Add Bookmark sheet on the eval's own window (Cancel discards nothing). The
# window is found by its recorded id, then by its title only if no other Safari window shares it.
safari_cancel_sheet() {
  wid="$(record_get safari-window)" || { skip "no complete record of the eval's Safari window: no sheet cancelled"; return 0; }
  title="$(osascript - "$wid" <<'AS'
on run argv
  tell application "Safari" to return name of window id ((item 1 of argv) as integer)
end run
AS
)" || { skip "the eval's Safari window is gone: no sheet cancelled"; return 0; }
  osascript - "$title" <<'AS'
on run argv
  set t to item 1 of argv
  tell application "System Events"
    tell process "Safari"
      set hits to {}
      repeat with w in (every window)
        considering case
          if (name of w) is t then set end of hits to w
        end considering
      end repeat
      if (count of hits) is not 1 then
        log "state.sh: skip: more than one Safari window is titled " & t & "; no sheet cancelled"
        return
      end if
      set w to item 1 of hits
      if (count of sheets of w) > 0 then click button "Cancel" of sheet 1 of w
    end tell
  end tell
end run
AS
}

# GUARDED. Close the Safari window this row's setup recorded, and only when each of its tabs shows
# a file under ~/WingsuitTests/ or is blank (at least one fixture page). Anything else: skip.
safari_close_ours() {
  wid="$(record_get safari-window)" || { skip "no complete record of the Safari window setup opened: closed nothing"; return 0; }
  record_drop safari-window
  record_drop safari-before
  osascript - "$wid" "file://$TESTS/" <<'AS'
on run argv
  set wid to (item 1 of argv) as integer
  set root to item 2 of argv
  if application "Safari" is not running then return
  tell application "Safari"
    if not (exists window id wid) then return
    set fixture to 0
    set other to 0
    repeat with u in (URL of every tab of window id wid)
      set u to contents of u
      if u is missing value or u is "" or u is "about:blank" or u starts with "favorites:" then
        -- a blank tab: nothing to lose
      else
        set ok to false
        considering case
          if (u starts with root) and (u does not contain "/../") then set ok to true
        end considering
        if ok then
          set fixture to fixture + 1
        else
          set other to other + 1
        end if
      end if
    end repeat
    if fixture > 0 and other is 0 then
      with timeout of 20 seconds
        close window id wid
      end timeout
    else
      log "state.sh: skip: Safari window " & wid & " shows a page that is not a ~/WingsuitTests/ fixture; left it open"
    end if
  end tell
end run
AS
}

# --- Mail --------------------------------------------------------------------------------------

# Ids of Mail's compose windows ("o:<id>") and of all its windows ("w:<id>").
mail_ids() {
  osascript <<'AS'
tell application "Mail"
  set out to ""
  repeat with i in (id of every outgoing message)
    set out to out & "o:" & (contents of i) & linefeed
  end repeat
  repeat with i in (id of every window)
    set out to out & "w:" & (contents of i) & linefeed
  end repeat
  return out
end tell
AS
}

# Fail unless Mail's frontmost window is the eval's own compose window: titled exactly
# "Wingsuit test", and every compose window with that subject is addressed only to
# $MAIL_TEST_ADDRESS. Runs before a row clicks Send.
mail_compose_is_ours() {
  [ -n "${MAIL_TEST_ADDRESS:-}" ] || return 1
  osascript - "$MAIL_TEST_ADDRESS" "Wingsuit test" <<'AS'
on run argv
  set addr to item 1 of argv
  set want to item 2 of argv
  tell application "Mail"
    repeat 20 times
      set frontName to ""
      repeat with w in (every window)
        try
          if (index of w) is 1 then set frontName to name of w
        end try
      end repeat
      set isOurs to false
      considering case
        if frontName is want then set isOurs to true
      end considering
      if isOurs then exit repeat
      delay 0.5
    end repeat
    if not isOurs then error "Mail's frontmost window is not the eval's compose window" number 3
    set seen to 0
    repeat with m in (every outgoing message)
      set s to subject of m
      set mine to false
      considering case
        if s is want then set mine to true
      end considering
      if mine then
        set seen to seen + 1
        set rcpts to (address of every to recipient of m) & (address of every cc recipient of m) & (address of every bcc recipient of m)
        if (count of rcpts) is 0 then error "the compose window has no recipient" number 3
        repeat with r in rcpts
          if (contents of r) is not addr then error "a Wingsuit test compose window is addressed to someone else" number 3
        end repeat
      end if
    end repeat
    if seen is 0 then error "no Wingsuit test compose window" number 3
  end tell
end run
AS
}

# GUARDED. Close the blank compose windows the row opened: id not in the mail-before record, no
# subject and no recipients. No `saving no`: Mail asks before it drops any text.
mail_close_new_blank() {
  keep="$(record_get mail-before)" || { skip "no complete record of Mail's windows before the row: closed nothing"; return 0; }
  record_drop mail-before
  osascript - "$keep" <<'AS'
on run argv
  set keep to paragraphs of (item 1 of argv)
  if application "Mail" is not running then return
  tell application "Mail"
    repeat with i in (id of every outgoing message)
      set i to contents of i
      if keep does not contain ("o:" & i) then
        try
          set m to outgoing message id i
          set s to subject of m
          set n to (count of to recipients of m) + (count of cc recipients of m) + (count of bcc recipients of m)
          if (s is missing value or s is "") and n is 0 then
            with timeout of 20 seconds
              close m
            end timeout
          else
            log "state.sh: skip: a new compose window has a subject or a recipient; left it open"
          end if
        on error e
          log "state.sh: skip: Mail compose window " & i & ": " & e
        end try
      end if
    end repeat
  end tell
end run
AS
}

# GUARDED. Close the compose and message windows the row opened whose subject or title is
# exactly one of the names: id not in the mail-before record.
mail_close_new_named() {
  keep="$(record_get mail-before)" || { skip "no complete record of Mail's windows before the row: closed nothing"; return 0; }
  record_drop mail-before
  osascript - "$keep" "$@" <<'AS'
on run argv
  set keep to paragraphs of (item 1 of argv)
  set names to rest of argv
  if application "Mail" is not running then return
  tell application "Mail"
    repeat with i in (id of every outgoing message)
      set i to contents of i
      try
        set s to subject of (outgoing message id i)
        set ours to false
        considering case
          if (keep does not contain ("o:" & i)) and (s is not missing value) and (names contains s) then set ours to true
        end considering
        if ours then
          with timeout of 20 seconds
            close (outgoing message id i) saving no
          end timeout
        end if
      on error e
        log "state.sh: skip: Mail compose window " & i & ": " & e
      end try
    end repeat
    repeat with i in (id of every window)
      set i to contents of i
      try
        set n to name of window id i
        set ours to false
        considering case
          if (keep does not contain ("w:" & i)) and (n is not missing value) and (names contains n) then set ours to true
        end considering
        if ours then
          with timeout of 20 seconds
            close window id i
          end timeout
        end if
      on error e
        log "state.sh: skip: Mail window " & i & ": " & e
      end try
    end repeat
  end tell
end run
AS
}

# GUARDED. For each exact subject: close the compose windows, and delete the drafts and sent
# copies, whose recipients are all $MAIL_TEST_ADDRESS (at least one). Without an address nothing
# can be proved ours, so nothing is touched.
#   mail_close_and_delete_exact [--recorded] <subject> ...
# With --recorded (a commands row's restore), a compose window is closed only when its id is not
# in the mail-before record that the row's setup.before wrote before the mailto URL opened: the
# row's own window, never one that was open before. Without a complete record nothing is touched.
mail_close_and_delete_exact() {
  [ -n "${MAIL_TEST_ADDRESS:-}" ] || { skip "MAIL_TEST_ADDRESS is empty, so no Mail item can be proved the evals': touched nothing"; return 0; }
  only_new=any
  keep=""
  if [ "${1:-}" = "--recorded" ]; then
    shift
    only_new=recorded
    keep="$(record_get mail-before)" || { skip "no complete record of Mail's windows before the row: touched nothing"; return 0; }
    record_drop mail-before
  fi
  osascript - "$MAIL_TEST_ADDRESS" "$only_new" "$keep" "$@" <<'AS'
on run argv
  set addr to item 1 of argv
  set onlyNew to ((item 2 of argv) is "recorded")
  set keep to paragraphs of (item 3 of argv)
  set names to items 4 thru -1 of argv
  if application "Mail" is not running then return
  tell application "Mail"
    repeat with i in (id of every outgoing message)
      set i to contents of i
      try
        set m to outgoing message id i
        set rcpts to (address of every to recipient of m) & (address of every cc recipient of m) & (address of every bcc recipient of m)
        set isNew to (not onlyNew) or (keep does not contain ("o:" & i))
        if my isOurs(subject of m, rcpts, names, addr) then
          if isNew then
            with timeout of 20 seconds
              close m saving no
            end timeout
          else
            log "state.sh: skip: a Wingsuit test compose window was open before the row; left it open"
          end if
        end if
      on error e
        log "state.sh: skip: Mail compose window " & i & ": " & e
      end try
    end repeat
    repeat with box in {drafts mailbox, sent mailbox}
      repeat with s in names
        set s to contents of s
        try
          set ms to (every message of (contents of box) whose subject is s)
        on error
          set ms to {}
        end try
        repeat with m in ms
          try
            set rcpts to (address of every to recipient of m) & (address of every cc recipient of m) & (address of every bcc recipient of m)
            if my isOurs(subject of m, rcpts, names, addr) then
              delete m
            else
              log "state.sh: skip: a message titled " & s & " is not addressed only to the test address; left it"
            end if
          on error e
            log "state.sh: skip: Mail message titled " & s & ": " & e
          end try
        end repeat
      end repeat
    end repeat
  end tell
end run

on isOurs(subj, rcpts, names, addr)
  if subj is missing value then return false
  set named to false
  considering case
    if names contains subj then set named to true
  end considering
  if not named then return false
  if (count of rcpts) is 0 then return false
  repeat with r in rcpts
    if (contents of r) is not addr then return false
  end repeat
  return true
end isOurs
AS
}

# --- Notes -------------------------------------------------------------------------------------

# Make sure the evals' own Notes folder "Wingsuit Tests" and its note "Wingsuit Scratch" exist,
# and show the note. Both are recognised by the ids in the notes-owned record, written when they
# were made. A folder of that name the evals did not make fails setup: it is never reused.
notes_ensure() {
  owned="$(record_get notes-owned)" || owned=""
  ids="$(osascript - "$owned" <<'AS'
on run argv
  set owned to paragraphs of (item 1 of argv)
  set fid to ""
  set nid to ""
  if (count of owned) >= 2 then
    set fid to item 1 of owned
    set nid to item 2 of owned
  end if
  set body0 to "<div><h1>Wingsuit Scratch</h1></div><div>scratch</div>"
  tell application "Notes"
    set fs to (every folder whose name is "Wingsuit Tests")
    if (count of fs) is 0 then
      set f to make new folder with properties {name:"Wingsuit Tests"}
      set n to make new note at f with properties {name:"Wingsuit Scratch", body:body0}
      return (id of f) & linefeed & (id of n)
    end if
    if (count of fs) > 1 then error "more than one Notes folder is named Wingsuit Tests" number 3
    set f to item 1 of fs
    if (id of f) is not fid then error "a Notes folder named Wingsuit Tests exists that the evals did not make; rename it to run the Notes evals" number 3
    if nid is not "" then
      if exists note id nid then
        if (id of container of note id nid) is fid then return fid & linefeed & nid
      end if
    end if
    set n to make new note at f with properties {name:"Wingsuit Scratch", body:body0}
    return fid & linefeed & (id of n)
  end tell
end run
AS
)" || return 1
  printf '%s\n' "$ids" | record_put notes-owned cat || return 1
  osascript - "$(printf '%s\n' "$ids" | sed -n 2p)" <<'AS'
on run argv
  tell application "Notes" to show note id (item 1 of argv)
end run
AS
}

# Ids of the notes in the evals' folder ("n:<id>") and of every folder ("f:<id>").
notes_before() {
  osascript - "$1" <<'AS'
on run argv
  tell application "Notes"
    set out to ""
    repeat with i in (id of every note of folder id (item 1 of argv))
      set out to out & "n:" & (contents of i) & linefeed
    end repeat
    repeat with i in (id of every folder)
      set out to out & "f:" & (contents of i) & linefeed
    end repeat
    return out
  end tell
end run
AS
}

# Reset the evals' own scratch note (by its recorded id, inside the evals' folder).
notes_reset_scratch() {
  owned="$(record_get notes-owned)" || { skip "no record of the evals' Notes folder: the scratch note was not reset"; return 0; }
  osascript - "$(printf '%s\n' "$owned" | sed -n 1p)" "$(printf '%s\n' "$owned" | sed -n 2p)" <<'AS'
on run argv
  set fid to item 1 of argv
  set nid to item 2 of argv
  tell application "Notes"
    if not (exists note id nid) then return
    if (id of container of note id nid) is not fid then
      log "state.sh: skip: the scratch note is no longer in Wingsuit Tests; not reset"
      return
    end if
    set body of note id nid to "<div><h1>Wingsuit Scratch</h1></div><div>scratch</div>"
  end tell
end run
AS
}

# GUARDED. Delete the empty notes the row made in the evals' folder: id not in notes-before.
notes_delete_new_empty() {
  owned="$(record_get notes-owned)" || { skip "no record of the evals' Notes folder: deleted nothing"; return 0; }
  keep="$(record_get notes-before)" || { skip "no complete record of the notes before the row: deleted nothing"; return 0; }
  osascript - "$(printf '%s\n' "$owned" | sed -n 1p)" "$(printf '%s\n' "$owned" | sed -n 2p)" "$keep" <<'AS'
on run argv
  set fid to item 1 of argv
  set nid to item 2 of argv
  set keep to paragraphs of (item 3 of argv)
  tell application "Notes"
    if not (exists folder id fid) then return
    repeat with i in (id of every note of folder id fid)
      set i to contents of i
      if (i is not nid) and (keep does not contain ("n:" & i)) then
        try
          if (plaintext of note id i) is "" then
            delete note id i
          else
            log "state.sh: skip: a new note in Wingsuit Tests has text; left it"
          end if
        on error e
          log "state.sh: skip: note " & i & ": " & e
        end try
      end if
    end repeat
  end tell
end run
AS
}

# GUARDED. Delete the empty Notes folders the row made whose name is exactly one of the names:
# id not in notes-before, no notes and no folders inside.
notes_delete_folder_exact() {
  keep="$(record_get notes-before)" || { skip "no complete record of the Notes folders before the row: deleted nothing"; return 0; }
  osascript - "$keep" "$@" <<'AS'
on run argv
  set keep to paragraphs of (item 1 of argv)
  set names to rest of argv
  tell application "Notes"
    repeat with i in (id of every folder)
      set i to contents of i
      if keep does not contain ("f:" & i) then
        try
          set f to folder id i
          set named to false
          considering case
            if names contains (name of f) then set named to true
          end considering
          if named then
            if (count of notes of f) is 0 and (count of folders of f) is 0 then
              delete f
            else
              log "state.sh: skip: the new Notes folder " & (name of f) & " is not empty; left it"
            end if
          end if
        on error e
          log "state.sh: skip: Notes folder " & i & ": " & e
        end try
      end if
    end repeat
  end tell
end run
AS
}

# GUARDED. Delete the notes inside the evals' own folder whose name is exactly one of the names.
# A note with such a name anywhere else is reported and left alone.
notes_delete_exact() {
  owned="$(record_get notes-owned)" || { skip "no record of the evals' Notes folder: deleted nothing"; return 0; }
  osascript - "$(printf '%s\n' "$owned" | sed -n 1p)" "$(printf '%s\n' "$owned" | sed -n 2p)" "$@" <<'AS'
on run argv
  set fid to item 1 of argv
  set nid to item 2 of argv
  set names to rest of rest of argv
  tell application "Notes"
    if not (exists folder id fid) then
      log "state.sh: skip: the evals' Notes folder is gone; deleted nothing"
      return
    end if
    repeat with i in (id of every note of folder id fid)
      set i to contents of i
      try
        set named to false
        considering case
          if (i is not nid) and (names contains (name of note id i)) then set named to true
        end considering
        if named then delete note id i
      on error e
        log "state.sh: skip: note " & i & ": " & e
      end try
    end repeat
    repeat with s in names
      set s to contents of s
      try
        repeat with n in (every note whose name is s)
          if (id of container of n) is not fid then log "state.sh: skip: a note named " & s & " outside Wingsuit Tests; left it"
        end repeat
      end try
    end repeat
  end tell
end run
AS
}

# --- Calendar ----------------------------------------------------------------------------------

# GUARDED. Delete the events whose title is exactly one of the names, that start between the
# start of yesterday and the end of tomorrow, and that have no attendees (deleting one with
# attendees would notify them). Others with that title are reported and left alone.
calendar_delete_exact() {
  osascript - "$@" <<'AS'
on run argv
  set names to argv
  if application "Calendar" is not running then return
  set lo to current date
  set time of lo to 0
  set lo to lo - (1 * days)
  set hi to lo + (3 * days)
  tell application "Calendar"
    repeat with c in (every calendar)
      repeat with s in names
        set s to contents of s
        try
          set es to (every event of c whose summary is s)
        on error
          set es to {}
        end try
        repeat with e in es
          try
            set named to false
            considering case
              if (summary of e) is s then set named to true
            end considering
            if named then
              set d to start date of e
              if d < lo or d >= hi then
                log "state.sh: skip: an event titled " & s & " is not within a day of today; left it"
              else if (count of attendees of e) > 0 then
                log "state.sh: skip: an event titled " & s & " has attendees; left it"
              else
                delete e
              end if
            end if
          on error err
            log "state.sh: skip: event titled " & s & ": " & err
          end try
        end repeat
      end repeat
    end repeat
  end tell
end run
AS
}

# --- Music -------------------------------------------------------------------------------------

music_state() {
  osascript <<'AS'
tell application "Music"
  return (shuffle enabled as text) & "," & (song repeat as text) & "," & (sound volume as text) & "," & (player state as text)
end tell
AS
}

# Music: remember shuffle, repeat, volume and player state so restore can put them back.
music_record() {
  app_up Music || return 1
  record_put music music_state
}

# --- task verbs: clear and cleanup -------------------------------------------------------------

case "$verb" in
  clear)
    shift
    ws_rm "$@" || exit 1
    exit 0
    ;;
  cleanup)
    kind="$2"
    shift 2
    [ "$#" -gt 0 ] || usage
    for n in "$@"; do
      case "$n" in
        "Wingsuit test"*) ;;
        *) skip "'$n' is not a Wingsuit test name: touched nothing"; exit 0 ;;
      esac
    done
    case "$kind" in
      notes) notes_delete_exact "$@" ;;
      calendar) calendar_delete_exact "$@" ;;
      mail) mail_close_and_delete_exact "$@" ;;
      *) usage ;;
    esac
    exit 0
    ;;
  setup|restore) [ "$#" -eq 2 ] || usage ;;
  *) usage ;;
esac

# --- states ------------------------------------------------------------------------------------
# A setup exits non-zero when it can't build its state or can't record what teardown needs: the
# runner then skips the row and never runs its restore. A restore always exits 0 and prints a
# `state.sh: skip:` line for anything it left alone.

case "$verb:$name" in

  # Finder -----------------------------------------------------------------
  setup:finder-back)
    finder_go || die "no single ~/WingsuitTests/ Finder window to navigate"
    ;;
  setup:finder-forward)
    finder_go || die "no single ~/WingsuitTests/ Finder window to navigate"
    menu_click Finder Go Back || die "Go > Back failed"
    ;;
  setup:finder-select)
    finder_ours front > /dev/null || die "the ~/WingsuitTests/ Finder window is not frontmost"
    osascript - "$TESTS/q4-notes.txt" <<'AS' || die "could not select q4-notes.txt"
on run argv
  tell application "Finder" to select ((POSIX file (item 1 of argv)) as alias)
end run
AS
    ;;
  restore:finder-newfolder)
    ws_rmdir "$TESTS/untitled folder"
    ;;

  # Safari -----------------------------------------------------------------
  setup:safari-window)
    safari_window || die "could not open and record the eval's own Safari window"
    ;;
  setup:safari-back)
    safari_window || die "could not open and record the eval's own Safari window"
    safari_second_page || die "could not load the second page"
    ;;
  setup:safari-forward)
    safari_window || die "could not open and record the eval's own Safari window"
    safari_second_page || die "could not load the second page"
    sleep 1
    safari_ours_in_front || die "the eval's Safari window is not frontmost"
    menu_click Safari History Back || die "History > Back failed"
    ;;
  restore:safari)
    safari_close_ours
    ;;
  restore:safari-private)
    safari_close_ours
    skip "a private window the row opened can't be proved the evals'; left it open, close it by hand"
    ;;
  restore:safari-bookmark)
    safari_cancel_sheet
    safari_close_ours
    ;;

  # Mail -------------------------------------------------------------------
  setup:mail-window)
    app_up Mail || die "Mail did not start"
    ;;
  setup:mail-newmessage)
    app_up Mail || die "Mail did not start"
    record_put mail-before mail_ids || die "could not record Mail's windows"
    ;;
  setup:mail-welcome)
    app_up Mail || die "Mail did not start"
    record_put mail-before mail_ids || die "could not record Mail's windows"
    open -g -a Mail "$TESTS/welcome.eml" || die "could not open welcome.eml"
    ;;
  setup:mail-before)
    [ -n "${MAIL_TEST_ADDRESS:-}" ] || die "MAIL_TEST_ADDRESS is empty"
    app_up Mail || die "Mail did not start"
    record_put mail-before mail_ids || die "could not record Mail's windows"
    ;;
  setup:mail-compose)
    mail_compose_is_ours || die "Mail's frontmost window is not the eval's own compose window to \$MAIL_TEST_ADDRESS"
    ;;
  restore:mail)
    mail_close_and_delete_exact --recorded "Wingsuit test"
    ;;
  restore:mail-newmessage)
    mail_close_new_blank
    ;;
  restore:mail-reply)
    mail_close_new_named "Wingsuit test: Welcome to the Q4 review" "Re: Wingsuit test: Welcome to the Q4 review" "Fwd: Wingsuit test: Welcome to the Q4 review"
    ;;
  restore:mail-filter)
    menu_click Mail View "Show All Messages" 2>/dev/null || skip "View > Show All Messages failed"
    ;;

  # Notes: every Notes row works on the evals' own scratch note, never on a note of yours ----
  setup:notes-folder)
    notes_ensure || die "could not set up the evals' own Wingsuit Tests folder"
    ;;
  setup:notes-scratch)
    notes_ensure || die "could not set up the evals' own Wingsuit Tests folder"
    fid="$(record_get notes-owned | sed -n 1p)"
    [ -n "$fid" ] || die "no record of the evals' Notes folder"
    record_put notes-before notes_before "$fid" || die "could not record the notes before the row"
    win_record Notes || die "could not record the Notes windows"
    ;;
  setup:notes-gallery)
    sh "$0" setup notes-scratch || exit 1
    menu_click Notes View "as Gallery" || die "View > as Gallery failed"
    ;;
  restore:notes)
    notes_delete_new_empty
    notes_delete_folder_exact "Wingsuit test folder"
    record_drop notes-before
    notes_reset_scratch
    win_restore Notes
    ;;
  restore:notes-view)
    sh "$0" restore notes
    menu_click Notes View "as List" 2>/dev/null || skip "View > as List failed"
    ;;

  # TextEdit ---------------------------------------------------------------
  setup:textedit-edited)
    textedit_edit_fixture || die "could not edit ~/WingsuitTests/letter.rtf"
    ;;
  setup:textedit-untitled)
    record_put textedit-windows textedit_window_ids || die "could not record TextEdit's windows"
    ;;
  restore:textedit)
    textedit_close_fixture_docs
    cp "${WS_FIXTURES:?}/letter.rtf" "$TESTS/letter.rtf"
    ;;
  restore:textedit-new)
    textedit_close_new_untitled
    sh "$0" restore textedit
    ;;

  # Calendar ---------------------------------------------------------------
  setup:calendar-window)
    app_up Calendar || die "Calendar did not start"
    sleep 1
    win_record Calendar || die "could not record the Calendar windows"
    menu_click Calendar View "Go to Today" 2>/dev/null || skip "View > Go to Today failed"
    ;;
  restore:calendar)
    calendar_delete_exact "Wingsuit test event"
    win_restore Calendar
    ;;

  # Music ------------------------------------------------------------------
  setup:music-window)
    app_up Music || die "Music did not start"
    ;;
  setup:music-paused)
    music_record || die "could not record Music's state"
    osascript -e 'tell application "Music" to pause' || die "pause failed"
    ;;
  setup:music-playing)
    music_record || die "could not record Music's state"
    osascript -e 'tell application "Music"' -e 'set sound volume to 20' -e 'play' -e 'end tell' || die "play failed"
    ;;
  setup:music-levels)
    music_record || die "could not record Music's state"
    osascript -e 'tell application "Music"' -e 'set sound volume to 50' -e 'set shuffle enabled to false' -e 'set song repeat to off' -e 'end tell' || die "could not set the levels"
    ;;
  restore:music)
    rec="$(record_get music)" || { skip "no complete record of Music's state: left it as it is"; exit 0; }
    record_drop music
    IFS=, read -r shuffle repeat volume state <<EOF
$rec
EOF
    osascript - "$shuffle" "$repeat" "$volume" "$state" <<'AS' || skip "could not put Music back"
on run argv
  tell application "Music"
    set shuffle enabled to ((item 1 of argv) is "true")
    if (item 2 of argv) is "all" then
      set song repeat to all
    else if (item 2 of argv) is "one" then
      set song repeat to one
    else
      set song repeat to off
    end if
    set sound volume to ((item 3 of argv) as integer)
    if (item 4 of argv) is not "playing" then pause
  end tell
end run
AS
    ;;
  restore:music-miniplayer)
    menu_click Music View "Switch to Full Player" 2>/dev/null || skip "View > Switch to Full Player failed"
    sh "$0" restore music
    ;;

  # Numbers: the row's own import of Q4.csv, told apart from yours by its id -------------------
  setup:numbers-before)
    record_drop numbers-ours
    numbers_launch_settled || die "could not start Numbers in the background"
    record_put numbers-before numbers_unsaved_q4_ids || die "could not read Numbers' open documents"
    [ -z "$(record_get numbers-before)" ] || die "an unsaved Numbers document named Q4 is already open; save or close it first"
    ;;
  setup:numbers-q4)
    sh "$0" setup numbers-before || exit 1
    cp "${WS_FIXTURES:?}/Q4.csv" "$TESTS/Q4.csv" || die "could not copy Q4.csv"
    open -g -a Numbers "$TESTS/Q4.csv" || die "could not open Q4.csv"
    record_put numbers-ours numbers_find_ours || die "the Q4 import did not open"
    ;;
  setup:numbers-edited)
    sh "$0" setup numbers-q4 || exit 1
    numbers_edit_ours || die "could not edit the Q4 import"
    ;;
  setup:numbers-undone)
    sh "$0" setup numbers-edited || exit 1
    numbers_ours_in_front || die "the Q4 import is not Numbers' frontmost window, so Undo could reach another document"
    osascript -e 'tell application "System Events" to tell process "Numbers" to click menu item 1 of menu 1 of menu bar item "Edit" of menu bar 1' || die "Edit > Undo failed"
    ;;
  restore:numbers)
    numbers_close_new_q4
    ;;

  # Preview ----------------------------------------------------------------
  setup:preview-page2)
    menu_click Preview Go "Next Page" || die "Go > Next Page failed"
    ;;
  setup:preview-markup)
    menu_click Preview View "Show Markup Toolbar" || die "View > Show Markup Toolbar failed"
    ;;
  restore:preview)
    preview_close_fixture_docs
    sleep 1
    cp "${WS_FIXTURES:?}/sample.pdf" "$TESTS/sample.pdf"
    cp "${WS_FIXTURES:?}/swatch.png" "$TESTS/swatch.png"
    ;;

  *)
    echo "state.sh: unknown state '$verb $name'" >&2
    exit 2
    ;;
esac
exit 0
