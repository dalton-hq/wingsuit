#!/bin/sh
# The small local website the Safari tasks browse. One generator, so a page is edited in one place.
#
#   make-site.sh build <dest> [page ...]   rebuild <dest> with the named pages (default: all), and
#                                          record which Safari windows are open now
#   make-site.sh urls  <dest>              print "<window id> <url>" for each Safari tab showing <dest>
#   make-site.sh close <dest>              close the Safari windows opened since `build` that show
#                                          only <dest> pages or blank tabs
#
# <dest> must be a folder strictly under ~/WingsuitTests/. Pages: index pricing docs contact form
# result long. Teardown is fail-closed: a window that was open before `build`, or that shows any
# other page, is left alone and named in one `make-site.sh: skip:` line. The record of the windows
# open at `build` ends in `#ok`; without a complete record, `close` closes nothing.
set -eu

verb="${1:-}"
dest="${2:-}"
[ -n "${HOME:-}" ] && [ "$HOME" != / ] || { echo "make-site.sh: HOME is not set" >&2; exit 2; }
case "$dest" in
  "$HOME"/WingsuitTests/?*) ;;
  *) echo "make-site.sh: <dest> must be under ~/WingsuitTests/, got '$dest'" >&2; exit 2 ;;
esac
case "$dest" in
  *..*|*//*|*/./*|*/.|*/|"$HOME"/WingsuitTests/.state*) echo "make-site.sh: odd <dest> '$dest'" >&2; exit 2 ;;
esac
rec="$HOME/WingsuitTests/.state/site-safari"
root="file://$dest/"

# GUARDED. Remove the previous copy of <dest>: only a path strictly under ~/WingsuitTests/.
site_clear() {
  case "$dest" in "$HOME"/WingsuitTests/?*) ;; *) exit 2 ;; esac
  case "$dest" in *..*|*//*|*/./*|*/.|*/|"$HOME"/WingsuitTests/.state*) exit 2 ;; esac
  rm -rf -- "$dest"
}

# Record the ids of the Safari windows open now, ending in "#ok", written atomically.
site_record() {
  mkdir -p "$(dirname "$rec")"
  tmp="$rec.tmp.$$"
  osascript > "$tmp" <<'AS'
if application "Safari" is not running then return ""
tell application "Safari"
  set out to ""
  repeat with i in (id of every window)
    set out to out & (contents of i) & linefeed
  end repeat
  return out
end tell
AS
  printf '#ok\n' >> "$tmp"
  mv -f "$tmp" "$rec"
}

# Print "<window id> <url>" for each Safari tab whose URL is a page of <dest>. Reads only.
site_urls() {
  osascript - "$root" <<'AS'
on run argv
  set root to item 1 of argv
  if application "Safari" is not running then return ""
  set out to ""
  tell application "Safari"
    repeat with i in (id of every window)
      set i to contents of i
      try
        repeat with u in (URL of every tab of window id i)
          set u to contents of u
          if u is not missing value then
            considering case
              if u starts with root then set out to out & (i as text) & " " & u & linefeed
            end considering
          end if
        end repeat
      end try
    end repeat
  end tell
  return out
end run
AS
}

# GUARDED. Close the Safari windows that were not open at `build` (by id) and whose tabs all show
# <dest> pages or are blank. Anything else with a <dest> page in it is left alone and reported.
site_close() {
  if [ ! -f "$rec" ] || [ ! -r "$rec" ] || [ "$(tail -n 1 "$rec")" != "#ok" ]; then
    echo "make-site.sh: skip: no complete record of the Safari windows open at build; closed nothing" >&2
    return 0
  fi
  keep="$(sed '$d' "$rec")"
  : > "$rec"
  osascript - "$keep" "$root" <<'AS'
on run argv
  set keep to paragraphs of (item 1 of argv)
  set root to item 2 of argv
  if application "Safari" is not running then return
  tell application "Safari"
    repeat with i in (id of every window)
      set i to contents of i
      try
        set site to 0
        set other to 0
        repeat with u in (URL of every tab of window id i)
          set u to contents of u
          if u is missing value or u is "" or u is "about:blank" or u starts with "favorites:" then
            -- a blank tab: nothing to lose
          else
            set ok to false
            considering case
              if u starts with root then set ok to true
            end considering
            if ok then
              set site to site + 1
            else
              set other to other + 1
            end if
          end if
        end repeat
        if site > 0 then
          if keep contains (i as text) then
            log "make-site.sh: skip: a Safari window open before the task shows the test site; left it"
          else if other > 0 then
            log "make-site.sh: skip: a new Safari window mixes the test site with other pages; left it"
          else
            with timeout of 20 seconds
              close window id i
            end timeout
          end if
        end if
      on error e
        log "make-site.sh: skip: Safari window " & i & ": " & e
      end try
    end repeat
  end tell
end run
AS
}

page() {
  case "$1" in
    index) cat > index.html <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Test Site Home</title></head>
<body><h1>Test Site</h1>
<nav><a href="pricing.html">Pricing</a> <a href="docs.html">Docs</a> <a href="contact.html">Contact us</a> <a href="form.html">Sign up</a> <a href="long.html">Long read</a></nav>
</body></html>
EOF
    ;;
    pricing) cat > pricing.html <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Pricing</title></head>
<body><h1>Pricing</h1><p>Free plan: $0 per month.</p><p>Pro plan: $29 per month.</p><p><a href="index.html">Home</a></p></body></html>
EOF
    ;;
    docs) cat > docs.html <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Docs</title></head>
<body><h1>Docs</h1><p>Read the guide.</p><p><a href="index.html">Home</a></p></body></html>
EOF
    ;;
    contact) cat > contact.html <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Contact</title></head>
<body><h1>Contact us</h1><p>We reply within a day.</p><p><a href="index.html?from=contact">Home</a></p></body></html>
EOF
    ;;
    form) cat > form.html <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Sign up</title></head>
<body><h1>Sign up</h1>
<form action="result.html" method="get">
<p><label>Name <input type="text" name="name"></label></p>
<p><label><input type="checkbox" name="newsletter"> Newsletter</label></p>
<p><button type="submit">Send</button></p>
</form></body></html>
EOF
    ;;
    result) cat > result.html <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Thanks</title></head>
<body><h1>Thanks for signing up</h1></body></html>
EOF
    ;;
    long) cat > long.html <<'EOF'
<!doctype html><html><head><meta charset="utf-8"><title>Long read</title></head>
<body id="top"><h1>A long page</h1>
<div style="height:3000px">Keep scrolling.</div>
<p><a href="#top">Back to top</a></p></body></html>
EOF
    ;;
    *) echo "make-site.sh: unknown page '$1'" >&2; exit 2 ;;
  esac
}

case "$verb" in
  build)
    shift 2
    [ "$#" -gt 0 ] || set -- index pricing docs contact form result long
    site_clear
    mkdir -p "$dest"
    cd "$dest" || exit 1
    for p in "$@"; do page "$p"; done
    site_record
    ;;
  urls)
    site_urls
    ;;
  close)
    site_close
    ;;
  *) echo "usage: make-site.sh build|urls|close <dest> [page ...]" >&2; exit 2 ;;
esac
