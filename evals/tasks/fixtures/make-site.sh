#!/bin/sh
# The small local website the Safari tasks browse. One generator, so a page is edited in one place.
#
#   make-site.sh build <dest> [page ...]   rebuild <dest> with the named pages (default: all)
#   make-site.sh close <dest>              close the Safari tabs showing <dest> and nothing else
#
# <dest> must be under ~/WingsuitTests/. Pages: index pricing docs contact form result long.
set -eu

verb="${1:-}"
dest="${2:-}"
case "$dest" in
  "$HOME"/WingsuitTests/?*) ;;
  *) echo "make-site.sh: <dest> must be under ~/WingsuitTests/, got '$dest'" >&2; exit 2 ;;
esac
case "$dest" in *..*) echo "make-site.sh: no .. in <dest>" >&2; exit 2 ;; esac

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
    rm -rf "$HOME/WingsuitTests/${dest#"$HOME"/WingsuitTests/}"
    mkdir -p "$dest"
    cd "$dest" || exit 1
    for p in "$@"; do page "$p"; done
    ;;
  close)
    osascript - "$dest" <<'AS'
on run argv
  set root to item 1 of argv
  tell application "Safari"
    repeat with w in (reverse of (every window))
      repeat with t in (reverse of (every tab of w))
        try
          if URL of t contains "WingsuitTests/site" or URL of t contains root then close t
        end try
      end repeat
    end repeat
  end tell
end run
AS
    ;;
  *) echo "usage: make-site.sh build|close <dest> [page ...]" >&2; exit 2 ;;
esac
