#!/bin/sh
# Per-row starting state and teardown for evals/commands/commands.jsonl.
#
#   state.sh setup   <state>   build the state a row needs, so no row depends on an earlier one
#   state.sh restore <state>   put back what the row may have changed, and close what setup opened
#
# The eval runner calls this (never `make test`). Rules this file keeps:
#   * It deletes only items named "Wingsuit test ..." (Notes, Calendar, Mail), the Notes folder
#     "Wingsuit Tests" and the note "Wingsuit Scratch". Nothing else of yours is touched.
#   * It never activates an app or moves the cursor: apps launch with `open -g`, windows are
#     handled through Accessibility attributes and menus, with no key presses.
#   * Files are only written under ~/WingsuitTests/.
#   * Windows that were already minimized or full screen before the row are left alone.
# Needs the one-time Automation grants from `make setup-evals` (Notes, Calendar, Mail, Safari,
# Music, Finder, TextEdit, Numbers and System Events).
set -u

[ "$#" -eq 2 ] || { echo "usage: state.sh setup|restore <state>" >&2; exit 2; }
verb="$1"
name="$2"
mkdir -p "$HOME/WingsuitTests/.state"

# --- helpers ------------------------------------------------------------------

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

# Remember which windows of a process are minimized or full screen, and where window 1 is.
win_record() {
  osascript - "$1" <<'AS' > "$HOME/WingsuitTests/.state/win-$1.keep"
on run argv
  set out to ""
  tell application "System Events"
    if not (exists process (item 1 of argv)) then return ""
    tell process (item 1 of argv)
      repeat with w in (every window)
        try
          if (value of attribute "AXMinimized" of w is true) or (value of attribute "AXFullScreen" of w is true) then set out to out & (name of w) & linefeed
        end try
      end repeat
    end tell
  end tell
  return out
end run
AS
  osascript - "$1" <<'AS' > "$HOME/WingsuitTests/.state/win-$1.bounds"
on run argv
  tell application "System Events"
    if not (exists process (item 1 of argv)) then return ""
    tell process (item 1 of argv)
      if (count of windows) is 0 then return ""
      set p to position of window 1
      set s to size of window 1
      return ((item 1 of p) as text) & "," & ((item 2 of p) as text) & "," & ((item 1 of s) as text) & "," & ((item 2 of s) as text)
    end tell
  end tell
end run
AS
}

# Undo what a row did to a process's windows: un-minimize and leave full screen on windows that
# were not already that way, and put window 1 back where it was.
win_restore() {
  keep="$(cat "$HOME/WingsuitTests/.state/win-$1.keep" 2>/dev/null || true)"
  bounds="$(cat "$HOME/WingsuitTests/.state/win-$1.bounds" 2>/dev/null || true)"
  osascript - "$1" "$keep" "$bounds" <<'AS'
on run argv
  set keepNames to item 2 of argv
  set b to item 3 of argv
  tell application "System Events"
    if not (exists process (item 1 of argv)) then return
    tell process (item 1 of argv)
      repeat with w in (every window)
        if keepNames does not contain (name of w) then
          try
            if value of attribute "AXFullScreen" of w is true then set value of attribute "AXFullScreen" of w to false
          end try
          try
            if value of attribute "AXMinimized" of w is true then set value of attribute "AXMinimized" of w to false
          end try
        end if
      end repeat
      if b is not "" and (count of windows) > 0 then
        set AppleScript's text item delimiters to ","
        set parts to text items of b
        set AppleScript's text item delimiters to ""
        try
          set position of window 1 to {(item 1 of parts) as integer, (item 2 of parts) as integer}
          set size of window 1 to {(item 3 of parts) as integer, (item 4 of parts) as integer}
        end try
      end if
    end tell
  end tell
end run
AS
}

# Close the windows of a process whose title contains $2, with the close button.
close_windows() {
  osascript - "$1" "$2" <<'AS'
on run argv
  tell application "System Events"
    if not (exists process (item 1 of argv)) then return
    tell process (item 1 of argv)
      repeat with w in (reverse of (every window))
        try
          if (name of w) contains (item 2 of argv) then click (first button of w whose subrole is "AXCloseButton")
        end try
      end repeat
    end tell
  end tell
end run
AS
}

# Finder: show the given folders in order in the front window, so it has history.
finder_go() {
  mkdir -p "$HOME/WingsuitTests/nav-a" "$HOME/WingsuitTests/nav-b"
  osascript - "$HOME/WingsuitTests/nav-a" "$HOME/WingsuitTests/nav-b" <<'AS'
on run argv
  tell application "Finder"
    if (count of Finder windows) is 0 then make new Finder window
    repeat with p in argv
      set target of front Finder window to ((POSIX file (contents of p)) as alias)
    end repeat
  end tell
end run
AS
}

# Safari: a window of our own, so the row never uses one of yours. Its id is remembered.
safari_window() {
  osascript - "file://$HOME/WingsuitTests/links.html" <<'AS' > "$HOME/WingsuitTests/.state/safari-window"
on run argv
  tell application "Safari"
    make new document with properties {URL:(item 1 of argv)}
    return id of front window
  end tell
end run
AS
}

# Safari: a second page in the same tab, so Back has somewhere to go.
safari_second_page() {
  osascript - "$(cat "$HOME/WingsuitTests/.state/safari-window")" "file://$HOME/WingsuitTests/links.html?page=2" <<'AS'
on run argv
  tell application "Safari"
    set URL of current tab of (window id ((item 1 of argv) as integer)) to (item 2 of argv)
  end tell
end run
AS
}

safari_close_window() {
  osascript - "$(cat "$HOME/WingsuitTests/.state/safari-window" 2>/dev/null || echo 0)" <<'AS'
on run argv
  tell application "Safari"
    try
      close (window id ((item 1 of argv) as integer))
    end try
  end tell
end run
AS
}

# Music: remember shuffle, repeat, volume and player state so restore can put them back.
music_record() {
  app_up Music
  osascript <<'AS' > "$HOME/WingsuitTests/.state/music"
tell application "Music"
  return (shuffle enabled as text) & "," & (song repeat as text) & "," & (sound volume as text) & "," & (player state as text)
end tell
AS
}

# TextEdit: remember the names of the untitled documents that are open now.
textedit_record() {
  osascript <<'AS' > "$HOME/WingsuitTests/.state/textedit-untitled"
tell application "TextEdit"
  set out to ""
  repeat with d in (every document whose path is missing value)
    set out to out & (name of d) & linefeed
  end repeat
  return out
end tell
AS
}

# --- states -------------------------------------------------------------------

case "$verb:$name" in

  # Finder -----------------------------------------------------------------
  setup:finder-back)
    finder_go
    ;;
  setup:finder-forward)
    finder_go
    menu_click Finder Go Back
    ;;
  setup:finder-select)
    osascript - "$HOME/WingsuitTests/q4-notes.txt" <<'AS'
on run argv
  tell application "Finder" to select ((POSIX file (item 1 of argv)) as alias)
end run
AS
    ;;
  restore:finder-newfolder)
    rmdir "$HOME/WingsuitTests/untitled folder" 2>/dev/null || true
    ;;

  # Safari -----------------------------------------------------------------
  setup:safari-window)
    safari_window
    ;;
  setup:safari-back)
    safari_window
    safari_second_page
    ;;
  setup:safari-forward)
    safari_window
    safari_second_page
    menu_click Safari History Back
    ;;
  restore:safari)
    safari_close_window
    ;;
  restore:safari-private)
    close_windows Safari "Private"
    safari_close_window
    ;;
  restore:safari-bookmark)
    osascript <<'AS'
tell application "System Events"
  tell process "Safari"
    try
      if (count of sheets of window 1) > 0 then click button "Cancel" of sheet 1 of window 1
    end try
  end tell
end tell
AS
    safari_close_window
    ;;

  # Mail -------------------------------------------------------------------
  setup:mail-window)
    app_up Mail
    ;;
  setup:mail-newmessage)
    app_up Mail
    osascript -e 'tell application "Mail" to return count of (every window whose name is "New Message")' > "$HOME/WingsuitTests/.state/mail-newmessage"
    ;;
  restore:mail)
    osascript <<'AS'
tell application "Mail"
  try
    close (every window whose name contains "Wingsuit test") saving no
  end try
  try
    delete (every message of drafts mailbox whose subject contains "Wingsuit test")
  end try
  try
    delete (every message of sent mailbox whose subject contains "Wingsuit test")
  end try
end tell
AS
    ;;
  restore:mail-newmessage)
    before="$(cat "$HOME/WingsuitTests/.state/mail-newmessage" 2>/dev/null || echo 1)"
    if [ "$before" = 0 ]; then
      osascript -e 'tell application "Mail" to close (every window whose name is "New Message") saving no' 2>/dev/null || true
    fi
    ;;
  restore:mail-filter)
    menu_click Mail View "Show All Messages" 2>/dev/null || true
    ;;

  # Notes: every Notes row works on one scratch note, never on a note of yours -----
  setup:notes-scratch)
    win_record Notes
    osascript <<'AS'
tell application "Notes"
  if not (exists folder "Wingsuit Tests") then make new folder with properties {name:"Wingsuit Tests"}
  if not (exists note "Wingsuit Scratch" of folder "Wingsuit Tests") then make new note at folder "Wingsuit Tests" with properties {name:"Wingsuit Scratch", body:"<div><h1>Wingsuit Scratch</h1></div><div>scratch</div>"}
  show note "Wingsuit Scratch" of folder "Wingsuit Tests"
end tell
AS
    ;;
  setup:notes-gallery)
    sh "$0" setup notes-scratch
    menu_click Notes View "as Gallery"
    ;;
  restore:notes)
    osascript <<'AS'
tell application "Notes"
  if exists folder "Wingsuit Tests" then
    try
      delete (every note of folder "Wingsuit Tests" whose name is not "Wingsuit Scratch")
    end try
    try
      set body of note "Wingsuit Scratch" of folder "Wingsuit Tests" to "<div><h1>Wingsuit Scratch</h1></div><div>scratch</div>"
    end try
  end if
  try
    delete (every folder whose name begins with "Wingsuit test" and name is not "Wingsuit Tests")
  end try
end tell
AS
    win_restore Notes
    ;;
  restore:notes-view)
    sh "$0" restore notes
    menu_click Notes View "as List" 2>/dev/null || true
    ;;

  # TextEdit ---------------------------------------------------------------
  setup:textedit-edited)
    osascript <<'AS'
tell application "TextEdit"
  set d to first document whose path contains "WingsuitTests"
  set text of d to (text of d) & " edited"
end tell
AS
    ;;
  setup:textedit-untitled)
    textedit_record
    ;;
  restore:textedit)
    osascript -e 'tell application "TextEdit" to close (every document whose path contains "/WingsuitTests/") saving no' 2>/dev/null || true
    cp "${WS_FIXTURES:?}/letter.rtf" "$HOME/WingsuitTests/letter.rtf"
    win_restore TextEdit
    ;;
  restore:textedit-new)
    keep="$(cat "$HOME/WingsuitTests/.state/textedit-untitled" 2>/dev/null || true)"
    osascript - "$keep" <<'AS'
on run argv
  tell application "TextEdit"
    repeat with d in (reverse of (every document whose path is missing value))
      if (item 1 of argv) does not contain (name of d) then close d saving no
    end repeat
  end tell
end run
AS
    sh "$0" restore textedit
    ;;

  # Calendar ---------------------------------------------------------------
  setup:calendar-window)
    app_up Calendar
    win_record Calendar
    ;;
  restore:calendar)
    osascript <<'AS'
tell application "Calendar"
  repeat with c in calendars
    try
      delete (every event of c whose summary begins with "Wingsuit test")
    end try
  end repeat
end tell
AS
    win_restore Calendar
    ;;

  # Music ------------------------------------------------------------------
  setup:music-window)
    app_up Music
    ;;
  setup:music-paused)
    music_record
    osascript -e 'tell application "Music" to pause'
    ;;
  setup:music-playing)
    music_record
    osascript -e 'tell application "Music"' -e 'set sound volume to 20' -e 'play' -e 'end tell'
    ;;
  setup:music-levels)
    music_record
    osascript -e 'tell application "Music"' -e 'set sound volume to 50' -e 'set shuffle enabled to false' -e 'set song repeat to off' -e 'end tell'
    ;;
  restore:music)
    IFS=, read -r shuffle repeat volume state < "$HOME/WingsuitTests/.state/music" || exit 0
    osascript - "$shuffle" "$repeat" "$volume" "$state" <<'AS'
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
    menu_click Music View "Switch to Full Player" 2>/dev/null || true
    sh "$0" restore music
    ;;

  # Numbers ----------------------------------------------------------------
  setup:numbers-edited)
    osascript <<'AS'
tell application "Numbers"
  -- Only the imported fixture: named exactly "Q4" and never saved (no file).
  -- Never "front document", which could be one of the user's own.
  set targets to {}
  repeat with d in (every document whose name is "Q4")
    set f to missing value
    try
      set f to file of d
    end try
    if f is missing value then set end of targets to d
  end repeat
  if (count of targets) is not 1 then error "expected exactly one imported Q4 document" number 3
  tell (item 1 of targets) to tell active sheet to tell table 1 to set value of cell "B2" to 1300
end tell
AS
    ;;
  setup:numbers-undone)
    sh "$0" setup numbers-edited
    osascript -e 'tell application "System Events" to tell process "Numbers" to click menu item 1 of menu 1 of menu bar item "Edit" of menu bar 1'
    ;;
  restore:numbers)
    # Close only the imported fixture: named exactly "Q4" with no file on disk.
    # A user's own saved document (it has a file) is never touched.
    osascript <<'AS' 2>/dev/null || true
tell application "Numbers"
  repeat with d in (reverse of (every document whose name is "Q4"))
    set f to missing value
    try
      set f to file of d
    end try
    if f is missing value then close d saving no
  end repeat
end tell
AS
    ;;

  # Preview ----------------------------------------------------------------
  setup:preview-page2)
    menu_click Preview Go "Next Page"
    ;;
  setup:preview-markup)
    menu_click Preview View "Show Markup Toolbar"
    ;;
  restore:preview)
    close_windows Preview "sample.pdf"
    close_windows Preview "swatch.png"
    sleep 1
    cp "${WS_FIXTURES:?}/sample.pdf" "$HOME/WingsuitTests/sample.pdf"
    cp "${WS_FIXTURES:?}/swatch.png" "$HOME/WingsuitTests/swatch.png"
    win_restore Preview
    ;;

  *)
    echo "state.sh: unknown state '$verb $name'" >&2
    exit 2
    ;;
esac
