#!/bin/bash
# Work around files that older Command Line Tools leave behind when updated.
# They shadow the current ones and stop every `swift build`.
#   scripts/swift-clt.sh WORK_DIR [TOOLS_DIR]
# Prints a swiftc to use as SWIFT_EXEC, or nothing when the tools need no help.
# Never edits the tools.
set -euo pipefail
[[ $# == 1 || $# == 2 ]] && [[ $1 == /* && -d $1 ]] ||
  { echo 'Usage: scripts/swift-clt.sh /absolute/work/dir [/absolute/tools/dir]' >&2; exit 2; }
work="$1/swift-clt"
# Xcode has its own layout and none of these files.
tools="${2:-$(xcode-select -p)}"
module="$tools/usr/lib/swift/pm/ManifestAPI/PackageDescription.swiftmodule"
current="$module/arm64-apple-macos.swiftinterface"
private="$module/arm64-apple-macos.private.swiftinterface"
modulemap="$tools/usr/include/swift/module.modulemap"
compiler() { grep -m1 'swift-compiler-version' "$1" || true; }

flags=()
# The compiler prefers a private interface, even one from another release.
if [[ -f $current && -f $private && "$(compiler "$current")" != "$(compiler "$private")" ]]; then
  mkdir -p "$work/api/PackageDescription.swiftmodule"
  cp "$current" "$work/api/PackageDescription.swiftmodule/"
  flags+=(-I "$work/api")
fi
# Redefines SwiftBridging, which breaks `import Foundation`. shell/Makefile hides it too.
if [[ -f $modulemap ]]; then
  mkdir -p "$work"
  : > "$work/empty.modulemap"
  printf '{"version":0,"case-sensitive":"false","roots":[{"type":"file","name":"%s","external-contents":"%s"}]}\n' \
    "$modulemap" "$work/empty.modulemap" > "$work/overlay.yaml"
  flags+=(-vfsoverlay "$work/overlay.yaml" -Xcc -ivfsoverlay -Xcc "$work/overlay.yaml")
fi
[[ ${#flags[@]} -gt 0 ]] || exit 0
{
  echo '#!/bin/bash'
  printf 'exec'
  printf ' %q' "$tools/usr/bin/swiftc" "${flags[@]}"
  echo ' "$@"'
} > "$work/swiftc"
chmod 755 "$work/swiftc"
echo "$work/swiftc"
