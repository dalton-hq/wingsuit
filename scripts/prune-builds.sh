#!/usr/bin/env bash
# Deletes the build folders (target/) of linked worktrees that are done with them.
# Each one is a 6-19 GB cache that cargo rebuilds if the worktree is used again,
# and nothing else ever deletes it.
#
# A worktree's build folder goes only when all of these hold:
#   - the worktree is a linked one, never the main checkout, and is not locked;
#   - cargo made the folder (target/CACHEDIR.TAG carries cargo's signature);
#   - the worktree's commit has landed on build/wingsuit or main
#     (PRUNE_INTO="branch ..." names other branches);
#   - no tracked file in the worktree has uncommitted changes;
#   - nothing in the folder was built in the last PRUNE_MIN_AGE_MINUTES minutes
#     (default 60);
#   - no process has a file open, or its working directory, inside the worktree.
# Only target/ is deleted. The worktree, its branch and its files stay.
#
# Usage: scripts/prune-builds.sh [--dry-run]
set -euo pipefail

dry_run=0
case "${1:-}" in
  "") ;;
  -n | --dry-run) dry_run=1 ;;
  -h | --help)
    awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
    exit 0
    ;;
  *)
    echo "usage: $0 [--dry-run]" >&2
    exit 2
    ;;
esac

min_age="${PRUNE_MIN_AGE_MINUTES:-60}"
case "$min_age" in
  "" | *[!0-9]*)
    echo "PRUNE_MIN_AGE_MINUTES must be a whole number of minutes, not '$min_age'" >&2
    exit 2
    ;;
esac

landed=""
for branch in ${PRUNE_INTO:-build/wingsuit main}; do
  if git rev-parse --verify --quiet "refs/heads/$branch^{commit}" >/dev/null; then
    landed="$landed $branch"
  fi
done
landed="${landed# }"
if [ -z "$landed" ]; then
  echo "none of these branches exist here: ${PRUNE_INTO:-build/wingsuit main}" >&2
  exit 1
fi

signature='Signature: 8a477f597d28d172789f06886806bc55'
candidates=""

human() {
  awk -v k="$1" 'BEGIN {
    if (k >= 1048576) printf "%.1f GB", k / 1048576
    else if (k >= 1024) printf "%.1f MB", k / 1024
    else printf "%d KB", k
  }'
}

kept() { echo "kept $1 ($2)"; }

# Checks one worktree. A build folder that passes every check but the in-use one
# joins the candidates, which are checked against open files all at once below.
consider() {
  local worktree="$1" commit="$2" locked="$3" main="$4"
  local target="$worktree/target" tag="" branch merged=0 changes
  [ -d "$target" ] || return 0
  if [ "$main" = 1 ]; then
    kept "$target" "the main checkout"
    return 0
  fi
  if [ "$locked" = 1 ]; then
    kept "$target" "the worktree is locked"
    return 0
  fi
  if [ -f "$target/CACHEDIR.TAG" ]; then
    IFS= read -r tag <"$target/CACHEDIR.TAG" || true
  fi
  if [ "$tag" != "$signature" ]; then
    kept "$target" "not a cargo build folder"
    return 0
  fi
  for branch in $landed; do
    if git merge-base --is-ancestor "$commit" "$branch" 2>/dev/null; then
      merged=1
      break
    fi
  done
  if [ "$merged" = 0 ]; then
    kept "$target" "not merged into ${landed// / or }"
    return 0
  fi
  if ! changes="$(git --no-optional-locks -C "$worktree" status --porcelain --untracked-files=no 2>/dev/null)" ||
    [ -n "$changes" ]; then
    kept "$target" "uncommitted changes"
    return 0
  fi
  if [ "$min_age" -gt 0 ] && [ -n "$(find "$target" -mmin "-$min_age" -print 2>/dev/null | head -n 1)" ]; then
    kept "$target" "built in the last $min_age minutes"
    return 0
  fi
  candidates="$candidates$worktree"$'\n'
}

worktree="" commit="" locked=0 main=1
while IFS= read -r line; do
  case "$line" in
    "worktree "*) worktree="${line#worktree }" ;;
    "HEAD "*) commit="${line#HEAD }" ;;
    locked | "locked "*) locked=1 ;;
    "")
      if [ -n "$worktree" ]; then
        consider "$worktree" "$commit" "$locked" "$main"
        main=0
      fi
      worktree="" commit="" locked=0
      ;;
  esac
done < <(git worktree list --porcelain && echo)

count=0
total=0
if [ -n "$candidates" ]; then
  if ! command -v lsof >/dev/null; then
    echo "lsof is missing, so what is in use cannot be told; nothing deleted" >&2
    exit 1
  fi
  open="$(mktemp "${TMPDIR:-/tmp}/prune-builds.XXXXXX")"
  trap 'rm -f "$open"' EXIT
  lsof -n -P -w -Fpcn >"$open" 2>/dev/null || true
  if [ ! -s "$open" ]; then
    echo "lsof listed no open files, so what is in use cannot be told; nothing deleted" >&2
    exit 1
  fi
  while IFS= read -r worktree; do
    [ -n "$worktree" ] || continue
    target="$worktree/target"
    real="$(cd "$worktree" && pwd -P)"
    user="$(awk -v a="$worktree" -v b="$real" '
      /^p/ { pid = substr($0, 2) }
      /^c/ { cmd = substr($0, 2) }
      /^n/ {
        n = substr($0, 2)
        if (n == a || n == b || index(n, a "/") == 1 || index(n, b "/") == 1) {
          print cmd " (pid " pid ")"
          exit
        }
      }' "$open")"
    if [ -n "$user" ]; then
      kept "$target" "in use by $user"
      continue
    fi
    kb="$(du -sk "$target" | awk '{ print $1 }')"
    if [ "$dry_run" = 1 ]; then
      echo "would delete $target ($(human "$kb"))"
    else
      rm -rf "$target"
      echo "deleted $target ($(human "$kb"))"
    fi
    count=$((count + 1))
    total=$((total + kb))
  done <<EOF
$candidates
EOF
fi

if [ "$count" = 0 ]; then
  echo "nothing to prune"
elif [ "$dry_run" = 1 ]; then
  echo "would free $(human "$total") from $count build folder(s); run without --dry-run to delete"
else
  echo "freed $(human "$total") from $count build folder(s)"
fi
