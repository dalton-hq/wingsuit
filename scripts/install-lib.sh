# The parts of install.sh with a choice in them, kept apart so they can be tested
# (crates/core/tests/install_lib.rs). Sourced by install.sh, never run.

say() { printf '    %-8s %s\n' "$1" "$2"; }

# ask_yes QUESTION HINT: true for yes. Enter is yes. With no terminal to answer on the answer
# is yes too, and HINT says how to choose otherwise. Piped input is never read as an answer.
ask_yes() {
  local answer=""
  if [[ ! -t 0 ]]; then
    say ask "$1 [Y/n] yes (no terminal to ask on; $2)"
    return 0
  fi
  printf '    %-8s %s [Y/n] ' ask "$1"
  read -r answer || answer=""
  case "$answer" in
    [nN] | [nN][oO]) return 1 ;;
    *) return 0 ;;
  esac
}

# wingsuit_link TARGET REPO: true when TARGET (what a link points at) is Wingsuit's: inside a
# Wingsuit.app, or inside the checkout REPO. A path that climbs with ".." is not trusted.
wingsuit_link() {
  [[ "$1" != *"/../"* ]] && [[ "$1" == */Wingsuit.app/Contents/MacOS/* || "$1" == "$2"/* ]]
}

# link_cli TARGET REPO: makes ~/.local/bin/wingsuit point at TARGET, creating the folder. Only
# ever replaces a link that is Wingsuit's (wingsuit_link). Fails when it leaves something alone.
link_cli() {
  local target="$1" repo="$2" link="$HOME/.local/bin/wingsuit" current
  if [[ -L "$link" ]]; then
    current="$(readlink "$link")"
    if [[ "$current" == "$target" ]]; then
      say ok "$link already points at $target"
      return 0
    fi
    if ! wingsuit_link "$current" "$repo"; then
      say note "$link points to $current, not to Wingsuit, so it is left alone. Wingsuit's CLI is $target"
      return 1
    fi
  elif [[ -e "$link" ]]; then
    say note "$link was not made by Wingsuit, so it is left alone. Wingsuit's CLI is $target"
    return 1
  fi
  if ! { mkdir -p "$HOME/.local/bin" && ln -sfn "$target" "$link"; }; then
    say note "could not link $link. Wingsuit's CLI is $target"
    return 1
  fi
  say done "linked $link to $target"
}

# local_bin_on_path PATH: true when ~/.local/bin is one of its folders.
local_bin_on_path() {
  case ":$1:" in
    *":$HOME/.local/bin:"* | *":$HOME/.local/bin/:"*) return 0 ;;
    *) return 1 ;;
  esac
}

# What to print when it is not: the line to add, ready to paste.
path_note() {
  local profile="~/.zshrc"
  [[ "${SHELL:-}" == */bash ]] && profile="~/.bash_profile"
  say note "~/.local/bin is not on your PATH. To type \"wingsuit\" in any terminal, run this once:"
  say "" "echo 'export PATH=\"\$HOME/.local/bin:\$PATH\"' >> $profile"
}
