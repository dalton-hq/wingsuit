#!/bin/zsh
# Build the Wingsuit Apple probes and a test Wingsuit.app with plain swiftc (no SwiftPM, no Xcode).
#   ./build.sh            -> build/*.  probes + build/Wingsuit.app (ad-hoc signed)
#   SIGN_ID="<identity>" ./build.sh   -> sign the app with that identity instead of ad-hoc
#   SWIFT_VERSION=5 ./build.sh        -> Swift 5 language mode (default 6; see apple-shell-apis.md §9)
set -euo pipefail
here=${0:A:h}
out=${OUT:-$here/build}
mkdir -p $out
swift_version=${SWIFT_VERSION:-6}

# The CLT on this Mac ships a stale usr/include/swift/module.modulemap that breaks `import Foundation`.
# Hide it with a VFS overlay only when it exists, so a fixed toolchain builds unchanged.
flags=(-swift-version $swift_version -O)
stale=/Library/Developer/CommandLineTools/usr/include/swift/module.modulemap
if [[ -f $stale ]]; then
  : > $out/empty.modulemap
  cat > $out/overlay.yaml <<YAML
{ "version": 0, "case-sensitive": "false", "roots": [ { "type": "directory",
  "name": "/Library/Developer/CommandLineTools/usr/include/swift",
  "contents": [ { "type": "file", "name": "module.modulemap", "external-contents": "$out/empty.modulemap" } ] } ] }
YAML
  flags+=(-vfsoverlay $out/overlay.yaml -Xcc -ivfsoverlay -Xcc $out/overlay.yaml)
fi

# Files with an @main type need -parse-as-library; top-level scripts must not have it.
for f in stt_stream speech_info speech_install speech_misc shell_ui hotkey_f19 \
         hotkey_modifiers_and_tap_fields panel_activation services tap_isolation; do
  echo "swiftc $f"
  swiftc $flags -parse-as-library $here/$f.swift -o $out/$f
done
for f in speech_auth perms post_move; do
  echo "swiftc $f"
  swiftc $flags $here/$f.swift -o $out/$f
done

# Test audio for stt_stream (16 kHz mono Int16 WAV).
if [[ ! -f $out/x.wav ]]; then
  say -v Samantha -o $out/x.aiff "open the Q4 sheet and update the totals"
  afconvert -f WAVE -d LEI16@16000 -c 1 $out/x.aiff $out/x.wav
  say -v Samantha -o $out/long.aiff "open the Q4 sheet and update the totals, then email Dana saying the numbers are ready, and close the window"
  afconvert -f WAVE -d LEI16@16000 -c 1 $out/long.aiff $out/long.wav
fi

# App bundle: Contents/{Info.plist, MacOS/Wingsuit, MacOS/wingsuit-core, Resources/}
app=$out/Wingsuit.app
rm -rf $app
mkdir -p $app/Contents/MacOS $app/Contents/Resources
cp $here/bundle/Info.plist $app/Contents/Info.plist
plutil -lint $app/Contents/Info.plist
swiftc $flags -parse-as-library $here/bundle_probe.swift -o $app/Contents/MacOS/Wingsuit
cp $out/perms $app/Contents/MacOS/wingsuit-core       # stand-in for the Rust core child process
cp $out/x.wav $app/Contents/Resources/x.wav

# Sign inside-out: nested executables first, then the bundle. No --deep.
id=${SIGN_ID:--}
codesign --force --sign "$id" --identifier dev.wingsuit.core --options runtime --timestamp=none $app/Contents/MacOS/wingsuit-core
codesign --force --sign "$id" --identifier dev.wingsuit.app  --options runtime --timestamp=none \
         --entitlements $here/bundle/entitlements.plist $app
codesign --verify --deep --strict $app
codesign -d -r- $app 2>&1 | tail -1
echo "run: open -W -n --stdout \$PWD/out.txt --stderr \$PWD/err.txt $app && cat out.txt"
